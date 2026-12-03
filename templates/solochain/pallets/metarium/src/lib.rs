#![cfg_attr(not(feature = "std"), no_std)]

/// Edit this file to define custom logic or remove it if it is not needed.
/// Learn more about FRAME and the core library of Substrate FRAME pallets:
/// <https://docs.substrate.io/reference/frame-pallets/>
pub use pallet::*;

#[cfg(test)]
mod mock;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod namespace_tests;

#[cfg(test)]
mod multisig_integration;

#[cfg(feature = "runtime-benchmarks")]
mod benchmarking;

mod migration;

#[frame_support::pallet]
pub mod pallet {

	use crate::migration::{migrate_to_v3, migrate_to_v4, migrate_to_v5, migrate_to_v6};
	use frame_support::{
		dispatch::DispatchResult, ensure, pallet_prelude::{ValueQuery, *}, BoundedVec,
		weights::Weight,
	};
	use frame_system::pallet_prelude::*;
	use scale_info::prelude::vec::Vec;

	/// The current storage version.
	const STORAGE_VERSION: StorageVersion = StorageVersion::new(6);

	#[pallet::pallet]
	#[pallet::storage_version(STORAGE_VERSION)]
	pub struct Pallet<T>(_);

	#[pallet::hooks]
	impl<T: Config> Hooks<BlockNumberFor<T>> for Pallet<T> {
		fn on_runtime_upgrade() -> frame_support::weights::Weight {
			// v3 no-ops when already applied; v4 backfills ChannelMembership for pre-upgrade channels;
			// v5 materializes adhoc_arikuri_allowed = true (v5 SHAPE, via alias) on every pre-v5 channel;
			// v6 replaces the bool with ChannelCommitPolicy (false→Minimal, true→AdHoc, committer/lag None).
			migrate_to_v3::<T>()
				.saturating_add(migrate_to_v4::<T>())
				.saturating_add(migrate_to_v5::<T>())
				.saturating_add(migrate_to_v6::<T>())
		}
	}

	/// Configure the pallet by specifying the parameters and types on which it depends.
	#[pallet::config]
	pub trait Config: frame_system::Config {
		/// Because this pallet emits events, it depends on the runtime's definition of an event.
		type RuntimeEvent: From<Event<Self>> + IsType<<Self as frame_system::Config>::RuntimeEvent>;
		/// The maximum size of a ChannelListenerNode's IP address
		type MaxIPAddressLength: Get<u32>;
		/// The maximum size of a ChannelListenerNode's SSH Public Key
		type MaxSSHPubKeyLength: Get<u32>;
		/// The maximum number of Channels that can be associated with a Node
		type MaxChannelsPerNode: Get<u32>;
		/// The maximum number of nodes that can commit to Channel
		type MaxActantsPerChannel: Get<u32>;
		/// The maximum number of nodes that can listen to Channel
		type MaxListenersPerChannel: Get<u32>;
		/// The maximum size of a Arikuri's Kuri
		type MaxKuriLength: Get<u32>;
		/// The maximum size of a commit
		type MaxCommitSize: Get<u64>;
		// The maximum number of arikuris that can be transferred
		type MaxArikurisToTransfer: Get<u32>;
		/// The maximum number of arikuris that may ride in one
		/// `channel_custodian_metadata_updated_with_arikuris` batch. A pure
		/// chain-capacity bound (block-weight ceiling for one batch extrinsic) —
		/// it never caps what a channel can commit: an oversized delta spreads
		/// its arikuri writes across extrinsics, then advances the root once.
		type MaxArikurisPerCommit: Get<u32>;
		// The maximum length of custodian metadata history
		type MaxCustodianMetadataHistoryLength: Get<u32>;
		/// How many blocks a commit-thread lock may be held before it goes stale and can be taken over.
		type CommitLockTtl: Get<BlockNumberFor<Self>>;
	}

	/// CLASSES ///

	pub type IPAddress<T> = BoundedVec<u8, <T as Config>::MaxIPAddressLength>;
	pub type SSHPubKey<T> = BoundedVec<u8, <T as Config>::MaxSSHPubKeyLength>;
	pub type ChannelsPerNode<T> = BoundedVec<u64, <T as Config>::MaxChannelsPerNode>;
	pub type ChannelActants<T> =
		BoundedVec<<T as frame_system::Config>::AccountId, <T as Config>::MaxActantsPerChannel>;
	pub type ChannelListeners<T> =
		BoundedVec<<T as frame_system::Config>::AccountId, <T as Config>::MaxListenersPerChannel>;
	pub type Kuri<T> = BoundedVec<u8, <T as Config>::MaxKuriLength>;
	pub type Kuris<T> = BoundedVec<Kuri<T>, <T as Config>::MaxArikurisToTransfer>;

	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, Default, TypeInfo, MaxEncodedLen,
	)]
	pub struct CustodianMetadataEntry<BlockNumber, AccountId, Kuri> {
		/// start block number of the custodian metadata
		pub start_block_number: BlockNumber,
		/// end block number of the custodian metadata (Optional)
		pub end_block_number: BlockNumber,
		/// Custodian metadata (Optional)
		pub custodian_metadata: Option<Kuri>,
		/// Custodian node
		pub custodian: AccountId,
	}

	pub type CustodianMetadataHistory<T> = BoundedVec<
		CustodianMetadataEntry<
			BlockNumberFor<T>,
			<T as frame_system::Config>::AccountId,
			Kuri<T>,
		>,
		<T as Config>::MaxCustodianMetadataHistoryLength,
	>;

	/// STORAGE OBJECTS ///

	/// Scribe info
	/// A Scribe is a substrate account that can self update its own info.
	/// If a Scribe has an IP address, it can behave as a Node, meaning it can listen to a
	/// channel, commit to a channel, and archive a channel. If a Scribe has an IP address and a SSH
	/// public key, it can behave as a public Node, meaning it can communicate with other
	/// Nodes.
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, Default, TypeInfo, MaxEncodedLen,
	)]
	pub struct NodeInfo<SSHPubKey, IPAddress> {
		/// Node SSH public key, it can be empty
		pub ssh_pub_key: SSHPubKey,
		/// Node IP address, it can be empty
		pub ip_address: IPAddress,
	}

	/// ListenerChannels info
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, Default, TypeInfo, MaxEncodedLen,
	)]
	pub struct ListenerChannelsInfo<ChannelListeners> {
		/// List of channels that the listener node is listening to
		pub channel_ids: ChannelListeners,
	}

	// Channel commit policy (storage v6)

	/// How much of a book's internal structure is individually attested on-chain.
	/// Three genuinely distinct DISPATCH behaviors (Minimal / Content+Detailed / AdHoc);
	/// `Content` vs `Detailed` differ only in the DECLARED promise a verifier holds the
	/// channel to (every changed leaf in the batch vs leaves + folder list-yObjs) — the
	/// pallet cannot check batch completeness (kuris are opaque; it has no tree knowledge)
	/// and cannot tell a leaf from a folder list. Dispatch admission per variant:
	///
	///   variant   | arikuri_added (24) | batch commit (34) | plain commit (23)
	///   Minimal   |        ✗           |         ✗         |        ✓
	///   Content   |        ✗           |         ✓         |        ✓
	///   Detailed  |        ✗           |         ✓         |        ✓
	///   AdHoc     |        ✓           |         ✓         |        ✓   (legacy, the default)
	///
	/// `Content`/`Detailed` close the standalone entrypoint: on a disciplined channel every
	/// attestation rides a commit — extending v5's no-bare-arikuri security argument to
	/// per-blob channels. `Minimal` is v5's `adhoc_arikuri_allowed = false`; `AdHoc` is `true`.
	#[derive(
		Clone, Copy, Encode, Decode, DecodeWithMemTracking, Eq, PartialEq, RuntimeDebug, TypeInfo,
		MaxEncodedLen,
	)]
	pub enum Granularity {
		/// Root + commit kuri only — the thin trust model (v5's commit+root-only).
		Minimal,
		/// Every changed leaf rides the commit batch (declared promise; batch-only).
		Content,
		/// Changed leaves + folder list-yObjs ride the batch (declared promise; batch-only).
		Detailed,
		/// Legacy per-blob attestation, standalone or batched — no completeness promise.
		AdHoc,
	}

	// Manual Default (not derived): `AdHoc` is the backward-compatible value — the
	// v5-migrated meaning of `adhoc_arikuri_allowed = true`. A derived first-variant
	// default (`Minimal`) would silently construct commit+root-only channels; the
	// strict tiers must only ever be chosen deliberately via `channel_commit_policy_set`.
	impl Default for Granularity {
		fn default() -> Self {
			Granularity::AdHoc
		}
	}

	/// The channel's commit policy — WHAT is individually attested (`granularity`), WHO may
	/// advance the root / commit thread (`authorized_committer`), and how stale the anchor
	/// may run (`max_anchor_lag`). Set only by the custodian/configurator via
	/// `channel_commit_policy_set` (call 35).
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, TypeInfo, MaxEncodedLen,
	)]
	pub struct ChannelCommitPolicy<AccountId> {
		/// Attestation granularity (dispatch table above).
		pub granularity: Granularity,
		/// The write model IS this Option: `None` = every-actant (commits race on the
		/// from_kuri CAS); `Some(addr)` = single-committer — ONLY this address may advance
		/// the root (calls 23/34) or take the commit-thread lock (call 20). May be a
		/// multisig/proxy account for a maintainer group. NOT the lock repurposed: the
		/// lock is a transient mutex with TTL stale-takeover — it cannot carry a role.
		pub authorized_committer: Option<AccountId>,
		/// Custodian's bound on anchor staleness for checkpointing books, in blocks.
		/// `None` = unbounded. ALARM-enforced by off-chain watchers, never dispatch-enforced
		/// — the chain cannot enforce liveness (rejecting a LATE anchor is anti-productive,
		/// and no extrinsic can be forced to arrive).
		pub max_anchor_lag: Option<u32>,
	}

	// Manual Default: the migrated meaning of a v5 `adhoc_arikuri_allowed = true` channel —
	// legacy granularity, every-actant, unbounded. Behavior-identical for existing channels.
	impl<AccountId> Default for ChannelCommitPolicy<AccountId> {
		fn default() -> Self {
			Self {
				granularity: Granularity::default(),
				authorized_committer: None,
				max_anchor_lag: None,
			}
		}
	}

	// Channel info

	// Channel V2
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, TypeInfo, MaxEncodedLen,
	)]
	pub struct ChannelInfo<
		AccountId,
		ChannelActants,
		ChannelListeners,
		Kuri,
		BlockNumber,
		CustodianMetadataHistory,
	> {
		/// block number when the channel was created
		pub block_number: BlockNumber,
		/// custodian address
		/// can change the data access setting address
		pub custodian: AccountId,
		/// access setting address
		/// can assign access to a node as an actant or a listener
		/// can pause or unpause the channel
		/// can archive the channel
		pub configurator: AccountId,
		/// channel identifier TODO : Convert Channel ID to MultiLocation
		pub id: u64,
		/// read_only
		pub paused: bool,
		/// archived
		pub archived: bool,
		/// actant list authorized to write to the channel
		pub actants: ChannelActants,
		/// listener list authorized to listen to the channel
		pub listeners: ChannelListeners,
		/// main metadata setting address
		/// can set the metadata of the channel
		/// can update the metadata of the channel
		pub maker: AccountId,
		/// channel metadata (optional)
		pub metadata: Option<Kuri>,
		/// historical custodian metadata is an empty list of dictionaries (optional)
		pub historical_custodian_metadata: CustodianMetadataHistory,
		/// custodian metadata
		pub custodian_metadata: Option<Kuri>,
		/// functional metadata
		pub functional_metadata: Option<Kuri>,
		/// The channel's commit policy (storage v6): attestation granularity, the
		/// authorized committer (write model), and the anchor-staleness bound.
		/// Replaces v5's `adhoc_arikuri_allowed` bool — `Minimal` was `false`,
		/// `AdHoc` was `true`. Set by the custodian/configurator via
		/// `channel_commit_policy_set` (the v5 bool setter, call 33, survives as a
		/// compat shim over `granularity`). NOTE: the manual `Default` impl sets
		/// `AdHoc`/every-actant/unbounded (the backward-compatible values) — every
		/// stricter setting is a deliberate opt-in.
		pub commit_policy: ChannelCommitPolicy<AccountId>,
	}

	// Manual Default (not derived): every field defaults; `commit_policy`'s own manual
	// Default supplies the backward-compatible AdHoc/every-actant/unbounded policy —
	// the strict settings must only ever be chosen deliberately via
	// `channel_commit_policy_set`.
	impl<
			AccountId: Default,
			ChannelActants: Default,
			ChannelListeners: Default,
			Kuri,
			BlockNumber: Default,
			CustodianMetadataHistory: Default,
		> Default
		for ChannelInfo<
			AccountId,
			ChannelActants,
			ChannelListeners,
			Kuri,
			BlockNumber,
			CustodianMetadataHistory,
		>
	{
		fn default() -> Self {
			Self {
				block_number: Default::default(),
				custodian: Default::default(),
				configurator: Default::default(),
				id: Default::default(),
				paused: Default::default(),
				archived: Default::default(),
				actants: Default::default(),
				listeners: Default::default(),
				maker: Default::default(),
				metadata: None,
				historical_custodian_metadata: Default::default(),
				custodian_metadata: None,
				functional_metadata: None,
				commit_policy: Default::default(),
			}
		}
	}

	/// ChannelMetadataCommitThread info
	/// A ChannelCustodianMetadataCommitThread is a thread that is associated with
	/// 	a channel,
	/// 	it's latest commit kuri,
	/// 	the commit transaction hash,
	/// 	and the scribe node that intended to commit to the channel's custodian metadata.
	/// A ChannelCustodianMetadataCommitThread is created when a scribe node attempts to commit to a
	/// channel's custodian metadata. A ChannelCustodianMetadataCommitThread also has a locked_by field
	/// that is set to the scribe node that has currently requested to commit to the channel's
	/// custodian metadata.

	/// ChannelMetadataCommitThread V3
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, Default, TypeInfo, MaxEncodedLen,
	)]
	pub struct ChannelCustodianMetadataCommitThreadInfo<AccountId, Kuri, Hash, BlockNumber> {
		/// Channel ID
		pub channel_id: u64,
		/// Latest commit kuri, can be empty if there is no latest commit
		pub latest_commit_kuri: Option<Kuri>,
		/// Latest commit transaction hash, can be empty if there is no latest commit
		pub latest_commit_transaction_hash: Option<Hash>,
		/// Scribe node that intended to commit to the channel's custodian metadata, can be empty if
		/// there is no latest commit
		pub scribe: Option<AccountId>,
		/// Scribe node that has currently requested to commit to the channel's custodian metadata,
		/// can be empty
		pub locked_by: Option<AccountId>,
		/// Block number when the latest commit was made, can be empty if there is no latest commit
		pub latest_commit_block_number: Option<BlockNumber>,
		/// Latest commit size, can be empty if there is no latest commit
		pub latest_commit_size: Option<u64>,
	}

	/// Arikuri info
	/// An Arikuri is a Kuri that is associated with a channel.
	/// A Kuri is a unique identifier that is a cryptographic hash of a file.
	#[derive(
		Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, Default, TypeInfo, MaxEncodedLen,
	)]
	pub struct ArikuriInfo<Kuri> {
		/// Arikuri kuri
		pub kuri: Kuri,
		/// Arikuri channel
		pub channel_id: u64,
		/// Arikuri status
		pub deleted: bool,
	}

	/// STORAGE MAPS TO DISPLAY THE CHAIN STATE ///

	pub type NodeInfoOf<T> = NodeInfo<SSHPubKey<T>, IPAddress<T>>;

	pub type ListenerChannelsInfoOf<T> = ListenerChannelsInfo<ChannelsPerNode<T>>;

	pub type ChannelInfoOf<T> = ChannelInfo<
		<T as frame_system::Config>::AccountId,
		ChannelActants<T>,
		ChannelListeners<T>,
		Kuri<T>,
		BlockNumberFor<T>,
		CustodianMetadataHistory<T>,
	>;

	pub type ChannelCustodianMetadataCommitThreadInfoOf<T> = ChannelCustodianMetadataCommitThreadInfo<
		<T as frame_system::Config>::AccountId,
		Kuri<T>,
		<T as frame_system::Config>::Hash,
		// <T as frame_system::Config>::BlockNumber,
		BlockNumberFor<T>,
	>;

	pub type ArikuriInfoOf<T> = ArikuriInfo<Kuri<T>>;

	/// STORAGE FUNCTIONS TO QUERY THE CHAIN STATE ///

	// The pallet's runtime storage items.

	#[pallet::storage]
	#[pallet::getter(fn is_node_in_scribe_set)]
	pub(super) type ScribeSetMap<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, bool, ValueQuery>;

	#[pallet::storage]
	#[pallet::getter(fn is_node_in_custodian_set)]
	pub(super) type CustodianSetMap<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, bool, ValueQuery>;

	/// The delegated scribe-permissions admin: a single key that, alongside Root, may
	/// add or remove scribes. Set or cleared only by Root via `set_scribe_admin`.
	#[pallet::storage]
	#[pallet::getter(fn scribe_admin)]
	pub(super) type ScribeAdmin<T: Config> = StorageValue<_, T::AccountId>;

	/// The delegated custodian-permissions admin: a single key that, alongside Root, may
	/// add or remove custodians. Set or cleared only by Root via `set_custodian_admin`.
	#[pallet::storage]
	#[pallet::getter(fn custodian_admin)]
	pub(super) type CustodianAdmin<T: Config> = StorageValue<_, T::AccountId>;

	#[pallet::storage]
	#[pallet::getter(fn node_info)]
	pub(super) type NodeInfoMap<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, NodeInfoOf<T>>;

	#[pallet::storage]
	#[pallet::getter(fn channels_per_listener)]
	pub(super) type ChannelsPerListenerMap<T: Config> = StorageMap<
		_,
		Blake2_128Concat,
		T::AccountId,
		BoundedVec<u64, <T as Config>::MaxChannelsPerNode>,
		ValueQuery,
	>;

	#[pallet::storage]
	#[pallet::getter(fn total_channels)]
	pub type TotalChannels<T> = StorageValue<_, u64>;

	#[pallet::storage]
	#[pallet::getter(fn channels)]
	pub(super) type Channels<T: Config> = StorageMap<_, Blake2_128Concat, u64, ChannelInfoOf<T>>;

	/// bookUUID → channel id: resolve a portable `mnem://<book>/…` identity to its channel on-chain.
	/// Additive (no `ChannelInfo` change, no storage migration); a bookUUID maps to exactly one channel.
	#[pallet::storage]
	#[pallet::getter(fn channel_for_book)]
	pub(super) type BookUuidToChannel<T: Config> =
		StorageMap<_, Blake2_128Concat, BoundedVec<u8, T::MaxKuriLength>, u64>;

	/// channel id → its bookUUID: the reverse, so a book list resolved from membership can be DISPLAYED
	/// (and the binding is one-to-one). Set once per channel via `channel_book_uuid_set`.
	#[pallet::storage]
	#[pallet::getter(fn book_uuid_of)]
	pub(super) type ChannelBookUuid<T: Config> =
		StorageMap<_, Blake2_128Concat, u64, BoundedVec<u8, T::MaxKuriLength>>;

	/// account → its principal channel id: resolve an address to the channel holding that
	/// operator's infrastructure-inventory book. One principal channel per account; the entry
	/// is self-keyed (the signer is the AccountId) so it can never be set for another account.
	/// An absent entry means inventory has not been bootstrapped for that account. Additive (no
	/// `ChannelInfo` change, no storage migration); baked into the template so federation never
	/// needs a runtime upgrade to resolve a new operator's inventory.
	#[pallet::storage]
	#[pallet::getter(fn principal_channel_of)]
	pub(super) type PrincipalChannelOf<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, u64>;

	/// (account, channel) → a role bitmask — the SCALABLE reverse membership index. `books_for_address`
	/// iterates the (account, *) prefix off-chain (unbounded, paginated), replacing the bounded
	/// `ChannelsPerListenerMap` and adding the previously-missing actant reverse index. ValueQuery: a
	/// `0` flag means not a member (the entry is removed when the last role is dropped).
	#[pallet::storage]
	#[pallet::getter(fn channel_membership)]
	pub(super) type ChannelMembership<T: Config> = StorageDoubleMap<
		_,
		Blake2_128Concat,
		T::AccountId,
		Blake2_128Concat,
		u64,
		u8,
		ValueQuery,
	>;

	#[pallet::storage]
	#[pallet::getter(fn channel_custodian_metadata_commit_threads)]
	pub(super) type ChannelCustodianMetadataCommitThreads<T: Config> =
		StorageMap<_, Blake2_128Concat, u64, ChannelCustodianMetadataCommitThreadInfoOf<T>>;

	/// Block at which each channel's commit-thread lock was acquired (for stale-lock takeover).
	#[pallet::storage]
	#[pallet::getter(fn commit_lock_acquired_at)]
	pub(super) type CommitLockAcquiredAt<T: Config> =
		StorageMap<_, Blake2_128Concat, u64, BlockNumberFor<T>>;

	#[pallet::storage]
	#[pallet::getter(fn is_channel_transfer_accepted)]
	pub(super) type ChannelTransferAccepted<T: Config> = StorageDoubleMap<
		_,
		Blake2_128Concat,
		u64,
		Blake2_128Concat,
		T::AccountId,
		bool,
		ValueQuery,
	>;

	#[pallet::storage]
	#[pallet::getter(fn total_arikuris)]
	pub type TotalArikuris<T> = StorageMap<_, Blake2_128Concat, u64, u64, ValueQuery>;

	#[pallet::storage]
	#[pallet::getter(fn arikuris)]
	pub(super) type Arikuris<T: Config> =
		StorageDoubleMap<_, Blake2_128Concat, u64, Blake2_128Concat, Kuri<T>, ArikuriInfoOf<T>>;

	#[pallet::storage]
	#[pallet::getter(fn is_arikuri_transfer_accepted)]
	pub(super) type ArikuriTransferAccepted<T: Config> =
		StorageDoubleMap<_, Blake2_128Concat, u64, Blake2_128Concat, Kuri<T>, bool, ValueQuery>;

	/// NAMESPACES — a namespace is a channel that may hold other channels.
	///
	/// A channel is marked a namespace in `NamespaceChannels`; any channel may name ONE namespace as its
	/// parent in `ChannelParent`. The actants of a namespace are its admins: they govern every channel
	/// under it, recursively (see `is_namespace_governor`). All four maps are additive — no existing
	/// storage changes shape, so the upgrade needs no migration.
	#[pallet::storage]
	#[pallet::getter(fn is_namespace_channel)]
	pub type NamespaceChannels<T> = StorageMap<_, Blake2_128Concat, u64, bool, ValueQuery>;

	/// child channel → its parent namespace channel (absent: the channel sits at the chain's root).
	#[pallet::storage]
	#[pallet::getter(fn channel_parent)]
	pub type ChannelParent<T> = StorageMap<_, Blake2_128Concat, u64, u64>;

	/// namespace channel → how many channels name it as their parent (a namespace with children
	/// cannot be unmarked).
	#[pallet::storage]
	#[pallet::getter(fn namespace_child_count)]
	pub type NamespaceChildCount<T> = StorageMap<_, Blake2_128Concat, u64, u32, ValueQuery>;

	/// A SEALED channel inherits governance but not membership: off-chain services (the index, the
	/// custodian's seating) do not extend inherited content seats or key roots into it. The chain records
	/// the flag; governance through the tree is unaffected by it.
	#[pallet::storage]
	#[pallet::getter(fn is_channel_sealed)]
	pub type ChannelSealed<T> = StorageMap<_, Blake2_128Concat, u64, bool, ValueQuery>;

	// Pallets use events to inform users when important changes are made.
	// https://docs.substrate.io/main-docs/build/events-errors/
	#[pallet::event]
	#[pallet::generate_deposit(pub(super) fn deposit_event)]
	pub enum Event<T: Config> {
		NodeUpdated(T::AccountId),
		NodeAddedToScribeSet(T::AccountId),
		NodeRemovedFromScribeSet(T::AccountId),
		ScribeAdminUpdated(Option<T::AccountId>),
		NodeAddedToCustodianSet(T::AccountId),
		NodeRemovedFromCustodianSet(T::AccountId),
		CustodianAdminUpdated(Option<T::AccountId>),
		ChannelCreated(u64),
		ChannelMakerUpdated(u64, T::AccountId),
		ChannelConfiguratorUpdated(u64, T::AccountId),
		NodeAddedToChannelActantSet(u64, T::AccountId),
		NodeRemovedFromChannelActantSet(u64, T::AccountId),
		NodeAddedToChannelListenerSet(u64, T::AccountId),
		NodeRemovedFromChannelListenerSet(u64, T::AccountId),
		ChannelPaused(u64),
		ChannelUnpaused(u64),
		ChannelArchived(u64),
		ChannelUnarchived(u64),
		ChannelTransferAccepted(u64, T::AccountId),
		ChannelTransferRejected(u64, T::AccountId),
		ChannelTransferred(u64, T::AccountId),
		ChannelMetadataUpdated(u64, BoundedVec<u8, T::MaxKuriLength>),
		ChannelCustodianMetadataUpdated(
			u64,
			BoundedVec<u8, T::MaxKuriLength>,
			BoundedVec<u8, T::MaxKuriLength>,
		),
		ChannelFunctionalMetadataUpdated(u64, BoundedVec<u8, T::MaxKuriLength>),
		/// The channel's ad-hoc-arikuri policy was set (channel_id, allowed).
		/// LEGACY (v5) — still emitted by the call-33 shim; v6 watchers should key on
		/// `ChannelCommitPolicySet`, which call 33 also emits.
		ChannelAdhocArikuriPolicySet(u64, bool),
		/// The channel's commit policy was set (channel_id, granularity,
		/// authorized_committer, max_anchor_lag) — the whole new policy in one event,
		/// so a committer's watcher can react to any flip with flush + policy re-read.
		ChannelCommitPolicySet(u64, Granularity, Option<T::AccountId>, Option<u32>),
		ChannelBookUuidSet(u64, BoundedVec<u8, T::MaxKuriLength>),
		ChannelCustodianMetadataCommitThreadLockRequested(u64, T::AccountId),
		ChannelCustodianMetadataCommitThreadLockReleased(u64, T::AccountId),
		ArikuriCreated(u64, BoundedVec<u8, T::MaxKuriLength>),
		ArikuriDeleted(u64, BoundedVec<u8, T::MaxKuriLength>),
		ArikuriUpdatedByRoot(BoundedVec<u8, T::MaxKuriLength>),
		ArikuriTransferAccepted(
			u64,
			u64,
			BoundedVec<Kuri<T>, T::MaxArikurisToTransfer>,
			T::AccountId,
		),
		ArikurisTransferred(u64, u64, BoundedVec<Kuri<T>, T::MaxArikurisToTransfer>),
		/// An account set which channel holds its inventory book: (account, channel_id).
		PrincipalChannelSet(T::AccountId, u64),
		/// A channel was marked (true) or unmarked (false) as a namespace: (channel_id, is_namespace).
		ChannelNamespaceMarked(u64, bool),
		/// A channel's parent namespace was set (Some) or cleared to the root (None):
		/// (channel_id, parent).
		ChannelParentSet(u64, Option<u64>),
		/// A channel was sealed (true) or unsealed (false): (channel_id, sealed).
		ChannelSealedSet(u64, bool),
	}

	// Errors inform users that something went wrong.
	#[pallet::error]
	pub enum Error<T> {
		/// Node has already been removed from the scribe set.
		NodeAlreadyRemovedFromScribeSet,
		/// Node has already been added to the scribe set.
		NodeAlreadyAddedToScribeSet,
		/// Invalid node.
		InvalidNode,
		/// A channel_listener IP address is longer than the allowed limit.
		MaxIPAddressLengthExceeded,
		/// A node SSH Pub Key is longer than the allowed limit.
		MaxSSHPubKeyLengthExceeded,
		/// The length of custodian metadata history is longer than the allowed limit.
		MaxCustodianMetadataHistoryLengthExceeded,
		/// The list of channels a node is associated with is longer than the allowed limit.
		MaxChannelsPerNodeExceeded,
		/// Node has already been removed from the custodian set.
		NodeAlreadyRemovedFromCustodianSet,
		/// Node has already been added to the custodian set.
		NodeAlreadyAddedToCustodianSet,
		/// Maximum allowed channel limit has been reached.
		MaxChannelsExceeded,
		/// Channel not found.
		ChannelNotFound,
		/// The channel already has a bookUUID bound.
		ChannelBookUuidAlreadySet,
		/// The bookUUID is already bound to another channel.
		BookUuidAlreadyBound,
		/// Channel Custodian Metadata Commit Thread not found.
		ChannelCustodianMetadataCommitThreadNotFound,
		/// Channel has already been archived.
		ChannelAlreadyArchived,
		/// Channel has not been archived.
		ChannelNotArchived,
		/// From Channel has already been archived.
		FromChannelAlreadyArchived,
		/// From Channel has already been paused.
		FromChannelAlreadyPaused,
		/// To Channel has already been archived.
		ToChannelAlreadyArchived,
		/// To Channel has already been paused.
		ToChannelAlreadyPaused,
		/// Maximum number of actant nodes per channel has been reached.
		MaxActantsPerChannelExceeded,
		/// Maximum number of listener nodes per channel has been reached.
		MaxListenersPerChannelExceeded,
		/// Node is not in the channel actant set.
		NodeDoesNotExistInChannelActantSet,
		/// Node is already in the channel actant set.
		NodeAlreadyExistsInChannelActantSet,
		/// Node is not in the channel listener set.
		NodeDoesNotExistInChannelListenerSet,
		/// Node is already in the channel listener set.
		NodeAlreadyExistsInChannelListenerSet,
		/// Channel is already paused.
		ChannelAlreadyPaused,
		/// Channel is already unpaused.
		ChannelAlreadyUnpaused,
		/// Channel custodian metadata commit thread is already locked.
		ChannelCustodianMetadataCommitThreadAlreadyLocked,
		/// Channel custodian metadata commit thread is not locked by the node.
		ChannelCustodianMetadataCommitThreadNotLockedByNode,
		/// Channel custodian metadata values do not match.
		ChannelCustodianMetadataMismatch,
		/// A Kuri is longer than the allowed limit.
		MaxKuriLengthExceeded,
		/// A commit size is longer than the allowed limit.
		MaxCommitSizeExceeded,
		/// The channel's granularity rejects this arikuri write: `Minimal` is
		/// commit+root-only (arikuris may only enter as the root/commit written by
		/// `channel_custodian_metadata_updated` itself); `Content`/`Detailed` are
		/// batch-only (standalone `arikuri_added` is rejected — every attestation
		/// rides a commit).
		AdHocArikuriRejected,
		/// The channel is single-committer (`commit_policy.authorized_committer` is set)
		/// and the signer is not the authorized committer: only the committer may advance
		/// the root (calls 23/34) or take the commit-thread lock (call 20). Other actants
		/// push via a fork + pull_request; the custodian may reassign the committer via
		/// `channel_commit_policy_set`.
		NotAuthorizedCommitter,
		/// The batch carries more arikuris than `MaxArikurisPerCommit`.
		MaxArikurisPerCommitExceeded,
		/// A commit's kuri (to_kuri / commit_kuri / a batched arikuri) is empty. Only
		/// from_kuri may be empty — the first-anchor sentinel. Pre-v5 this wall was a
		/// side effect of the to_kuri pre-existence check ("" was never an arikuri);
		/// now that the commit call writes its own kuris it must be explicit.
		EmptyKuriRejected,
		/// 404 for a Arikuri.
		ArikuriNotFound,
		/// Arikuri has already been added.
		ArikuriAlreadyAdded,
		/// Arikuri has already been deleted.
		ArikuriAlreadyDeleted,
		/// Arikuri transfer has not been accepted.
		ArikuriTransferNotAccepted,
		/// Maximum number of transferable arikuris' limit has been reached.
		MaxTransferableArikurisLimitExceeded,
		/// 403 for a caller.
		CallForbidden,
		/// The named parent is not a namespace channel.
		ParentNotANamespace,
		/// The named parent is archived.
		ParentArchived,
		/// Setting this parent would put the channel under itself.
		NamespaceCycle,
		/// The parent is already MAX_NAMESPACE_DEPTH levels deep.
		NamespaceTooDeep,
		/// A namespace that still has children cannot be unmarked.
		NamespaceHasChildren,
		/// The channel is already in the requested state (namespace mark, parent or seal).
		NamespaceStateUnchanged,
	}

	/// Genesis: pre-seed `PrincipalChannelOf` so a fresh chain resolves operators' inventory books
	/// with no runtime upgrade (e.g. the founder's inventory pointer). Entries are written verbatim
	/// (genesis is trusted config); the channel-exists check is enforced only on the extrinsic path.
	#[pallet::genesis_config]
	#[derive(frame_support::DefaultNoBound)]
	pub struct GenesisConfig<T: Config> {
		/// `(account, channel_id)` pairs written into `PrincipalChannelOf` at genesis.
		pub principal_channels: Vec<(T::AccountId, u64)>,
	}

	#[pallet::genesis_build]
	impl<T: Config> BuildGenesisConfig for GenesisConfig<T> {
		fn build(&self) {
			for (account, channel_id) in &self.principal_channels {
				<PrincipalChannelOf<T>>::insert(account, channel_id);
			}
		}
	}

	/// ChannelMembership role flags (a bitmask — an account can hold several roles in one channel).
	pub const ROLE_CUSTODIAN: u8 = 0b0000_0001;
	pub const ROLE_CONFIGURATOR: u8 = 0b0000_0010;
	pub const ROLE_MAKER: u8 = 0b0000_0100;
	pub const ROLE_ACTANT: u8 = 0b0000_1000;
	pub const ROLE_LISTENER: u8 = 0b0001_0000;

	/// How deep the namespace tree may go: a channel can be placed under a parent only when the parent has
	/// fewer than this many ancestors, and the governance walk looks at most this many levels up.
	pub const MAX_NAMESPACE_DEPTH: u32 = 8;

	// THE DEPTH INVARIANT: no channel ever has more than MAX_NAMESPACE_DEPTH ancestors. A channel is placed
	// only under a parent with fewer than MAX_NAMESPACE_DEPTH ancestors, and only a channel with NO
	// children may move (`channel_parent_set`), so a move never carries a subtree deeper than the bound.
	// The governance walk therefore always reaches the root.

	impl<T: Config> Pallet<T> {
		/// The strict ancestors of `channel_id`, nearest first, at most `limit` of them.
		pub fn namespace_ancestors(channel_id: u64, limit: u32) -> Vec<u64> {
			let mut out = Vec::new();
			let mut current = channel_id;
			while (out.len() as u32) < limit {
				match ChannelParent::<T>::get(current) {
					Some(parent) => {
						out.push(parent);
						current = parent;
					},
					None => break,
				}
			}
			out
		}

		/// Does `who` govern `channel_id` through the namespace tree? True when `who` is an actant (an
		/// admin) of any non-archived ancestor namespace within MAX_NAMESPACE_DEPTH levels. Governance is
		/// RECURSIVE: an admin of `/padimai` governs `/padimai/parann` and everything below it. A channel's
		/// own actants do NOT govern it by this rule — they write to it; its admins live one level up.
		pub fn is_namespace_governor(who: &T::AccountId, channel_id: u64) -> bool {
			!Self::governing_ancestors(who, channel_id).is_empty()
		}

		/// The ancestors of `channel_id` through which `who` governs it (non-archived ancestor namespaces
		/// that have `who` as an actant), nearest first.
		fn governing_ancestors(who: &T::AccountId, channel_id: u64) -> Vec<u64> {
			Self::namespace_ancestors(channel_id, MAX_NAMESPACE_DEPTH)
				.into_iter()
				.filter(|ancestor| {
					Channels::<T>::get(ancestor)
						.map(|c| !c.archived && c.actants.contains(who))
						.unwrap_or(false)
				})
				.collect()
		}

		/// Is the signer the chain's custodian node for this channel: its custodian, still in the
		/// custodian-set? It keeps root authority over every channel in its custody.
		fn is_chain_custodian(who: &T::AccountId, channel: &ChannelInfoOf<T>) -> bool {
			channel.custodian == *who && Self::is_node_in_custodian_set(who)
		}

		/// May `who` manage the seats (actants, listeners), pause state and configurator of `channel`?
		/// Its configurator always may; so may any governor through the namespace tree.
		fn may_manage_seats(who: &T::AccountId, channel_id: u64, channel: &ChannelInfoOf<T>) -> bool {
			channel.configurator == *who || Self::is_namespace_governor(who, channel_id)
		}

		/// May `who` place channels under `namespace_id` (create in it, move into it)? Its custodian,
		/// its configurator, its own admins (actants), and any governor above it.
		fn may_place_under(who: &T::AccountId, namespace_id: u64, namespace: &ChannelInfoOf<T>) -> bool {
			namespace.custodian == *who
				|| namespace.configurator == *who
				|| namespace.actants.contains(who)
				|| Self::is_namespace_governor(who, namespace_id)
		}

		/// Check that `parent` can take `channel_id` as a child: it exists, is a namespace, is not archived,
		/// is not the channel itself or below it, and is shallow enough.
		fn ensure_valid_parent(channel_id: u64, parent: u64) -> Result<ChannelInfoOf<T>, DispatchError> {
			let parent_info = Channels::<T>::get(parent).ok_or(Error::<T>::ChannelNotFound)?;
			ensure!(parent != channel_id, Error::<T>::NamespaceCycle);
			ensure!(NamespaceChannels::<T>::get(parent), Error::<T>::ParentNotANamespace);
			ensure!(!parent_info.archived, Error::<T>::ParentArchived);
			// by the depth invariant the walk reaches the root within MAX_NAMESPACE_DEPTH steps
			let walk = Self::namespace_ancestors(parent, MAX_NAMESPACE_DEPTH + 1);
			ensure!(!walk.contains(&channel_id), Error::<T>::NamespaceCycle);
			ensure!((walk.len() as u32) < MAX_NAMESPACE_DEPTH, Error::<T>::NamespaceTooDeep);
			Ok(parent_info)
		}

		/// Re-parent `channel_id` (bookkeeping only; callers check authority first).
		fn write_parent(channel_id: u64, parent: Option<u64>) {
			if let Some(old) = ChannelParent::<T>::get(channel_id) {
				NamespaceChildCount::<T>::mutate(old, |n| *n = n.saturating_sub(1));
			}
			match parent {
				Some(p) => {
					ChannelParent::<T>::insert(channel_id, p);
					NamespaceChildCount::<T>::mutate(p, |n| *n = n.saturating_add(1));
				},
				None => ChannelParent::<T>::remove(channel_id),
			}
			Self::deposit_event(Event::ChannelParentSet(channel_id, parent));
		}

		/// Create a channel under a namespace (`channel_added_under`; `channel_added` keeps its own body).
		fn create_channel(
			custodian: T::AccountId,
			configurator: T::AccountId,
		) -> Result<u64, DispatchError> {
			let channel_id: u64 = match <TotalChannels<T>>::get() {
				None => 1,
				Some(old) => old.checked_add(1).ok_or(Error::<T>::MaxChannelsExceeded)?,
			};
			<TotalChannels<T>>::put(channel_id);
			let new_custodian_metadata_history: BoundedVec<
				CustodianMetadataEntry<
					BlockNumberFor<T>,
					T::AccountId,
					BoundedVec<u8, T::MaxKuriLength>,
				>,
				T::MaxCustodianMetadataHistoryLength,
			> = Default::default();
			let new_channel = ChannelInfo {
				block_number: <frame_system::Pallet<T>>::block_number(),
				id: channel_id,
				custodian: custodian.clone(),
				configurator: configurator.clone(),
				maker: custodian.clone(),
				archived: false,
				paused: false,
				actants: Vec::with_capacity(T::MaxActantsPerChannel::get() as usize)
					.try_into()
					.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?,
				listeners: Vec::with_capacity(T::MaxListenersPerChannel::get() as usize)
					.try_into()
					.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?,
				metadata: Default::default(),
				custodian_metadata: Default::default(),
				historical_custodian_metadata: new_custodian_metadata_history,
				functional_metadata: Default::default(),
				// The backward-compatible policy: AdHoc granularity, every-actant, unbounded anchor
				// lag. The custodian/configurator may tighten any axis later.
				commit_policy: Default::default(),
			};
			<Channels<T>>::insert(channel_id, new_channel);
			Self::membership_add(&custodian, channel_id, ROLE_CUSTODIAN | ROLE_MAKER);
			Self::membership_add(&configurator, channel_id, ROLE_CONFIGURATOR);
			Self::deposit_event(Event::ChannelCreated(channel_id));
			Ok(channel_id)
		}

		/// Record that `account` holds `role` in `channel_id` (the ChannelMembership reverse index).
		fn membership_add(account: &T::AccountId, channel_id: u64, role: u8) {
			ChannelMembership::<T>::mutate(account, channel_id, |flags| *flags |= role);
		}

		/// Clear `role` for `account` in `channel_id`; drop the entry entirely when no roles remain.
		fn membership_remove(account: &T::AccountId, channel_id: u64, role: u8) {
			ChannelMembership::<T>::mutate(account, channel_id, |flags| *flags &= !role);
			if ChannelMembership::<T>::get(account, channel_id) == 0 {
				ChannelMembership::<T>::remove(account, channel_id);
			}
		}

		/// Idempotently ensure `kuri` is registered as an arikuri on `channel_id`:
		/// already present (even if soft-deleted) → no-op; absent → insert + count + event.
		/// Idempotent BY DESIGN so a crash-before-finalization re-drive of a commit,
		/// or a batch that overlaps standalone-filed arikuris, never wedges — the strict
		/// counterpart is the from_kuri CAS, which stays a hard failure.
		fn ensure_arikuri(channel_id: u64, kuri: &Kuri<T>) {
			if !Arikuris::<T>::contains_key(channel_id, kuri.clone()) {
				Arikuris::<T>::insert(
					channel_id,
					kuri.clone(),
					ArikuriInfo { kuri: kuri.clone(), channel_id, deleted: false },
				);
				TotalArikuris::<T>::mutate(channel_id, |total_arikuris| *total_arikuris += 1);
				Self::deposit_event(Event::ArikuriCreated(channel_id, kuri.clone()));
			}
		}
	}

	// Dispatchable functions to interact with the pallet and invoke state changes.
	#[pallet::call]
	impl<T: Config> Pallet<T> {
		/////// SCRIBE-SET FUNCTIONS ///////

		/// A node is added to the scribe-set by the root.
		#[pallet::call_index(0)]
		#[pallet::weight(
			Weight::from_parts(9_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_add_node_to_scribe_set(
			origin: OriginFor<T>,
			node: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// Root, or the delegated scribe-permissions admin (ScribeAdmin).
			if ensure_root(origin.clone()).is_err() {
				let who = ensure_signed(origin)?;
				ensure!(
					<ScribeAdmin<T>>::get().as_ref() == Some(&who),
					Error::<T>::CallForbidden
				);
			}

			// SANITY CHECKS //

			// Ensure that the node is not already in the scribe_set.
			ensure!(
				!Self::is_node_in_scribe_set(&node),
				Error::<T>::NodeAlreadyAddedToScribeSet
			);

			// UPDATE STORAGE //

			// Update ScribeSetMap storage.
			<ScribeSetMap<T>>::insert(&node, true);

			// EMIT EVENTS //

			// Emit NodeAddedToScribeSet event.
			Self::deposit_event(Event::NodeAddedToScribeSet(node));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// Root sets (or clears, with `None`) the delegated scribe-permissions admin —
		/// a single key that may thereafter add or remove scribes alongside Root.
		#[pallet::call_index(29)]
		#[pallet::weight(
			Weight::from_parts(9_000_000, 0)
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn set_scribe_admin(
			origin: OriginFor<T>,
			admin: Option<T::AccountId>,
		) -> DispatchResult {
			ensure_root(origin)?;
			match &admin {
				Some(a) => <ScribeAdmin<T>>::put(a),
				None => <ScribeAdmin<T>>::kill(),
			}
			Self::deposit_event(Event::ScribeAdminUpdated(admin));
			Ok(())
		}

		/// A node is removed from the scribe-set by the root.
		#[pallet::call_index(1)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(11_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_remove_node_from_scribe_set(
			origin: OriginFor<T>,
			node: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// Root, or the delegated scribe-permissions admin (ScribeAdmin).
			if ensure_root(origin.clone()).is_err() {
				let who = ensure_signed(origin)?;
				ensure!(
					<ScribeAdmin<T>>::get().as_ref() == Some(&who),
					Error::<T>::CallForbidden
				);
			}

			// SANITY CHECKS //

			// Check that the node is in the scribe_set.
			ensure!(
				Self::is_node_in_scribe_set(&node),
				Error::<T>::NodeAlreadyRemovedFromScribeSet
			);

			// UPDATE STORAGE //

			// Update ScribeSetMap storage.
			<ScribeSetMap<T>>::insert(&node, false);

			// EMIT EVENTS //

			// Emit NodeRemovedFromScribeSet event.
			Self::deposit_event(Event::NodeRemovedFromScribeSet(node));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/////// NODE-INFO FUNCTIONS ///////

		/// A node belonging to the scribe-set updates their own information.
		#[pallet::call_index(2)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(11_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn node_updated(
			origin: OriginFor<T>,
			ssh_pub_key: Vec<u8>,
			ip_address: Vec<u8>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// check that the ssh_pub_key is not longer than the allowed limit.
			let bounded_ssh_pub_key: BoundedVec<u8, T::MaxSSHPubKeyLength> =
				ssh_pub_key.try_into().map_err(|_| Error::<T>::MaxSSHPubKeyLengthExceeded)?;

			// check that the ip_address is not longer than the allowed limit.
			let bounded_ip_address: BoundedVec<u8, T::MaxIPAddressLength> =
				ip_address.try_into().map_err(|_| Error::<T>::MaxIPAddressLengthExceeded)?;

			// UPDATE STORAGE //

			// Update NodeInfoMap storage.
			<NodeInfoMap<T>>::insert(
				&signer,
				NodeInfo { ssh_pub_key: bounded_ssh_pub_key, ip_address: bounded_ip_address },
			);

			// EMIT EVENTS //

			// Emit NodeUpdated event.
			Self::deposit_event(Event::NodeUpdated(signer));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/////// INVENTORY FUNCTIONS ///////

		/// An account records which channel holds its infrastructure-inventory book.
		/// Self-keyed: the entry is stored under the signer, so no other account can set or
		/// hijack it; calling again overwrites (an inventory migration to a new channel). The
		/// channel must already exist. An absent entry means inventory is not bootstrapped.
		#[pallet::call_index(32)]
		#[pallet::weight(
			Weight::from_parts(11_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn set_principal_channel(origin: OriginFor<T>, channel_id: u64) -> DispatchResult {
			// INPUT VALIDATION //

			// any signed account may point ITS OWN inventory at a channel (self-keyed below).
			let signer = ensure_signed(origin)?;

			// SANITY CHECKS //

			// the channel must exist — you can't point inventory at a non-existent channel.
			ensure!(<Channels<T>>::contains_key(channel_id), Error::<T>::ChannelNotFound);

			// UPDATE STORAGE //

			// self-keyed: stored under the signer, so it can never be set for another account;
			// re-setting overwrites (inventory migration to a new channel).
			<PrincipalChannelOf<T>>::insert(&signer, channel_id);

			// EMIT EVENTS //

			// Emit PrincipalChannelSet event.
			Self::deposit_event(Event::PrincipalChannelSet(signer, channel_id));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A node belonging to the scribe-set has their information updated by the root.
		#[pallet::call_index(3)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(11_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_update_node(
			origin: OriginFor<T>,
			node: T::AccountId,
			ssh_pub_key: Vec<u8>,
			ip_address: Vec<u8>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// Check that the signer is a root.
			ensure_root(origin)?;

			// Check that the node is in the scribe_set.
			ensure!(
				Self::is_node_in_scribe_set(&node),
				Error::<T>::NodeAlreadyRemovedFromScribeSet
			);

			// SANITY CHECKS //

			// check that the ssh_pub_key is not longer than the allowed limit.
			let bounded_ssh_pub_key: BoundedVec<u8, T::MaxSSHPubKeyLength> =
				ssh_pub_key.try_into().map_err(|_| Error::<T>::MaxSSHPubKeyLengthExceeded)?;

			// check that the ip_address is not longer than the allowed limit.
			let bounded_ip_address: BoundedVec<u8, T::MaxIPAddressLength> =
				ip_address.try_into().map_err(|_| Error::<T>::MaxIPAddressLengthExceeded)?;

			// UPDATE STORAGE //

			// Create a new node.
			// Update NodeInfoMap storage.
			<NodeInfoMap<T>>::insert(
				&node,
				NodeInfo { ssh_pub_key: bounded_ssh_pub_key, ip_address: bounded_ip_address },
			);

			// EMIT EVENTS //

			// Emit NodeUpdated event.
			Self::deposit_event(Event::NodeUpdated(node));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/////// CHANNEL-CUSTODIAN-SET FUNCTIONS ///////

		/// A node is added to the custodian-set by the root.
		#[pallet::call_index(4)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(12_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_add_node_to_custodian_set(
			origin: OriginFor<T>,
			custodian: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// Root, or the delegated custodian-permissions admin (CustodianAdmin).
			if ensure_root(origin.clone()).is_err() {
				let who = ensure_signed(origin)?;
				ensure!(
					<CustodianAdmin<T>>::get().as_ref() == Some(&who),
					Error::<T>::CallForbidden
				);
			}

			// SANITY CHECKS //

			// Check that the node is in the scribe set.
			ensure!(
				Self::is_node_in_scribe_set(&custodian),
				Error::<T>::NodeAlreadyRemovedFromScribeSet
			);

			// Ensure that the node is not already in the custodian set.
			ensure!(
				!Self::is_node_in_custodian_set(&custodian),
				Error::<T>::NodeAlreadyAddedToCustodianSet
			);

			// UPDATE STORAGE //

			// Update CustodianSetMap storage.
			<CustodianSetMap<T>>::insert(&custodian, true);

			// EMIT EVENTS //

			// Emit NodeAddedToCustodianSet event.
			Self::deposit_event(Event::NodeAddedToCustodianSet(custodian));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// Root sets (or clears, with `None`) the delegated custodian-permissions admin —
		/// a single key that may thereafter add or remove custodians alongside Root.
		#[pallet::call_index(30)]
		#[pallet::weight(
			Weight::from_parts(9_000_000, 0)
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn set_custodian_admin(
			origin: OriginFor<T>,
			admin: Option<T::AccountId>,
		) -> DispatchResult {
			ensure_root(origin)?;
			match &admin {
				Some(a) => <CustodianAdmin<T>>::put(a),
				None => <CustodianAdmin<T>>::kill(),
			}
			Self::deposit_event(Event::CustodianAdminUpdated(admin));
			Ok(())
		}

		/// A node is removed from the custodian-set by the root.
		#[pallet::call_index(5)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(10_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_remove_node_from_custodian_set(
			origin: OriginFor<T>,
			custodian: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// Root, or the delegated custodian-permissions admin (CustodianAdmin).
			if ensure_root(origin.clone()).is_err() {
				let who = ensure_signed(origin)?;
				ensure!(
					<CustodianAdmin<T>>::get().as_ref() == Some(&who),
					Error::<T>::CallForbidden
				);
			}

			// SANITY CHECKS //

			// Ensure that the node is already in the custodian-set.
			ensure!(
				Self::is_node_in_custodian_set(&custodian),
				Error::<T>::NodeAlreadyRemovedFromCustodianSet
			);

			// UPDATE STORAGE //

			// Update CustodianSetMap storage.
			<CustodianSetMap<T>>::insert(&custodian, false);

			// EMIT EVENTS //

			// Emit NodeRemovedFromCustodianSet event.
			Self::deposit_event(Event::NodeRemovedFromCustodianSet(custodian));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/////// CHANNEL FUNCTIONS ///////

		/// A channel is added by a custodian (should also be a scribe).
		#[pallet::call_index(6)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(16_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(2))
		)]
		pub fn channel_added(
			origin: OriginFor<T>,
			configurator: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the signer is added to the custodian-set.
			ensure!(Self::is_node_in_custodian_set(&signer), Error::<T>::CallForbidden);

			// check that the configurator is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&configurator), Error::<T>::InvalidNode);

			// SANITY CHECKS //

			// None.

			// UPDATE STORAGE //

			// Create an empty channel_id.
			let channel_id: u64;

			// Update TotalChannels storage.
			match <TotalChannels<T>>::get() {
				None => {
					// set the channel_id to 1.
					channel_id = 1;
				},
				Some(old) => {
					// increment the channel_id by 1.
					channel_id = old.checked_add(1).ok_or(Error::<T>::MaxChannelsExceeded)?;
				},
			}
			<TotalChannels<T>>::put(channel_id);

			// Create an empty array for the new CustodianMetadataHistory.
			let new_custodian_metadata_history: BoundedVec<
				CustodianMetadataEntry<
					BlockNumberFor<T>,
					T::AccountId,
					BoundedVec<u8, T::MaxKuriLength>,
				>,
				T::MaxCustodianMetadataHistoryLength,
			> = Default::default();

			// Create a new channel. Set all metadata fields to their default values.
			let new_channel = ChannelInfo {
				block_number: <frame_system::Pallet<T>>::block_number(),
				id: channel_id.clone(),
				custodian: signer.clone(),
				configurator: configurator.clone(),
				maker: signer.clone(),
				archived: false,
				paused: false,
				actants: Vec::with_capacity(T::MaxActantsPerChannel::get() as usize)
					.try_into()
					.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?,
				listeners: Vec::with_capacity(T::MaxListenersPerChannel::get() as usize)
					.try_into()
					.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?,
				metadata: Default::default(),
				custodian_metadata: Default::default(),
				historical_custodian_metadata: new_custodian_metadata_history,
				functional_metadata: Default::default(),
				// The backward-compatible policy: AdHoc granularity, every-actant,
				// unbounded anchor lag. The custodian/configurator may tighten any
				// axis later via `channel_commit_policy_set`.
				commit_policy: Default::default(),
			};

			// Update Channels storage.
			<Channels<T>>::insert(channel_id.clone(), new_channel);

			// Record the creator's roles in the membership reverse index (custodian == maker == signer).
			Self::membership_add(&signer, channel_id, ROLE_CUSTODIAN | ROLE_MAKER);
			Self::membership_add(&configurator, channel_id, ROLE_CONFIGURATOR);

			// EMIT EVENTS //

			// Emit ChannelCreated event.
			Self::deposit_event(Event::ChannelCreated(channel_id));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// Bind a bookUUID to a channel — the portable `mnem://<book>/…` identity → this channel. Additive
		/// + bind-once: a channel gets exactly one bookUUID and a bookUUID maps to exactly one channel, so
		/// the resolution is unambiguous in both directions. Set by the channel's configurator or custodian
		/// (a scribe). Works for channels created before this upgrade, too.
		#[pallet::call_index(31)]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(2))
		)]
		pub fn channel_book_uuid_set(
			origin: OriginFor<T>,
			channel_id: u64,
			book_uuid: BoundedVec<u8, T::MaxKuriLength>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is a scribe.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// the channel must exist, and the signer must be its configurator or custodian.
			let channel = Channels::<T>::get(channel_id).ok_or(Error::<T>::ChannelNotFound)?;
			ensure!(
				channel.configurator == signer || channel.custodian == signer,
				Error::<T>::CallForbidden
			);

			// SANITY CHECKS // bind-once in both directions.
			ensure!(
				!ChannelBookUuid::<T>::contains_key(channel_id),
				Error::<T>::ChannelBookUuidAlreadySet
			);
			ensure!(
				!BookUuidToChannel::<T>::contains_key(&book_uuid),
				Error::<T>::BookUuidAlreadyBound
			);

			// UPDATE STORAGE //
			ChannelBookUuid::<T>::insert(channel_id, book_uuid.clone());
			BookUuidToChannel::<T>::insert(book_uuid.clone(), channel_id);

			// EMIT EVENTS //
			Self::deposit_event(Event::ChannelBookUuidSet(channel_id, book_uuid));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A configurator is updated by the channel's custodian (should also be a scribe).
		#[pallet::call_index(7)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(18_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
				// the membership reverse index: the role moves from the old configurator to the new
				.saturating_add(T::DbWeight::get().reads_writes(2, 2))
		)]
		pub fn channel_configurator_updated(
			origin: OriginFor<T>,
			channel_id: u64,
			new_configurator: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// The error order callers have always seen is kept: a signer outside the custodian-set is
			// refused before anything else UNLESS it governs the channel through the namespace tree.
			let in_custodian_set = Self::is_node_in_custodian_set(&signer);
			ensure!(
				in_custodian_set || Self::is_namespace_governor(&signer, channel_id),
				Error::<T>::CallForbidden
			);

			// check that the new_configurator is added to the scribe-set.
			ensure!(
				Self::is_node_in_scribe_set(&new_configurator),
				Error::<T>::InvalidNode
			);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel's custodian node, or a governor through the namespace
			// tree (an admin of an ancestor namespace).
			ensure!(
				(channel.custodian == signer && in_custodian_set)
					|| Self::is_namespace_governor(&signer, channel_id),
				Error::<T>::CallForbidden
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.configurator = new_configurator.clone();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// Keep the membership reverse index true: the role moves from the old configurator to the new.
			Self::membership_remove(&channel.configurator, channel_id, ROLE_CONFIGURATOR);
			Self::membership_add(&new_configurator, channel_id, ROLE_CONFIGURATOR);

			// EMIT EVENTS //

			// Emit ChannelConfiguratorUpdated event.
			Self::deposit_event(Event::ChannelConfiguratorUpdated(
				channel_id,
				new_configurator,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel is unarchived by the root.
		#[pallet::call_index(8)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(11_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3464))
				.saturating_add(T::DbWeight::get().reads(1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_unarchive_channel(origin: OriginFor<T>, channel_id: u64) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is the root.
			ensure_root(origin)?;

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the channel is archived.
			ensure!(channel.archived == true, Error::<T>::ChannelNotArchived);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.archived = false;
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelUnarchived event.
			Self::deposit_event(Event::ChannelUnarchived(channel_id));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel transfer acceptance is toggled by a potential custodian (should also be a scribe).
		#[pallet::call_index(9)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(16_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_transfer_acceptance_toggled(
			origin: OriginFor<T>,
			channel_id: u64,
			toggle_value: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the signer is added to the custodian-set.
			ensure!(Self::is_node_in_custodian_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// check that the channel_id does already exist.
			ensure!(Channels::<T>::get(channel_id.clone()) != None, Error::<T>::ChannelNotFound);

			// UPDATE STORAGE //

			// Update ChannelTransferAccepted storage.
			<ChannelTransferAccepted<T>>::insert(channel_id.clone(), signer.clone(), toggle_value);

			// EMIT EVENTS //

			// Emit ChannelTransferAccepted or ChannelTransferRejected event.
			if toggle_value {
				Self::deposit_event(Event::ChannelTransferAccepted(channel_id, signer));
			} else {
				Self::deposit_event(Event::ChannelTransferRejected(channel_id, signer));
			}

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel is transferred by the channel's custodian (should also be a scribe).
		/// Note: The signer need not be in the custodian-set. Such a situation could arise if the custodian is retired from the system.
		/// However, it is important that the signer (the channel's custodian) is still a scribe.
		#[pallet::call_index(10)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(23_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3538))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(2))
		)]
		pub fn channel_transferred(
			origin: OriginFor<T>,
			channel_id: u64,
			new_custodian: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the new_custodian is added to the scribe-set.
			ensure!(
				Self::is_node_in_scribe_set(&new_custodian),
				Error::<T>::CallForbidden
			);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel custodian node.
			ensure!(channel.custodian == signer, Error::<T>::CallForbidden);

			// check that the channel transfer is accepted by the new custodian node.
			ensure!(
				Self::is_channel_transfer_accepted(channel_id.clone(), &new_custodian),
				Error::<T>::CallForbidden
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			let bounded_historical_custodian_metadata: BoundedVec<
				CustodianMetadataEntry<
					BlockNumberFor<T>,
					T::AccountId,
					BoundedVec<u8, T::MaxKuriLength>,
				>,
				T::MaxCustodianMetadataHistoryLength,
			> = updated_channel
				.historical_custodian_metadata
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxCustodianMetadataHistoryLengthExceeded)?;

			let mut metadata_start_block_number = updated_channel.block_number.clone();

			// if existing historical_custodian_metadata is empty, set the
			// metadata_start_block_number to the channel's block number. Otherwise, set the
			// metadata_start_block_number to the latest historical_custodian_metadata entry's
			// end_block_number.
			if !updated_channel.historical_custodian_metadata.is_empty() {
				metadata_start_block_number = updated_channel
					.historical_custodian_metadata
					.last()
					.unwrap()
					.end_block_number
					.clone();
			}
			let bounded_updated_historical_custodian_metadata: BoundedVec<
				CustodianMetadataEntry<
					BlockNumberFor<T>,
					T::AccountId,
					BoundedVec<u8, T::MaxKuriLength>,
				>,
				T::MaxCustodianMetadataHistoryLength,
			> = bounded_historical_custodian_metadata
				.into_iter()
				// .chain(Some(latest_historical_custodian_metadata_entry.clone()).into_iter())
				.chain(Some(CustodianMetadataEntry {
					start_block_number: metadata_start_block_number,
					end_block_number: <frame_system::Pallet<T>>::block_number(),
					custodian: updated_channel.custodian.clone(),
					custodian_metadata: updated_channel.custodian_metadata.clone(),
				}))
				.collect::<Vec<_>>()
				.try_into()
				.map_err(|_| Error::<T>::MaxCustodianMetadataHistoryLengthExceeded)?;
			// set the updated historical_custodian_metadata.
			updated_channel.historical_custodian_metadata =
				bounded_updated_historical_custodian_metadata.clone();
			// set the custodian_metadata to the default value.
			updated_channel.custodian_metadata = Default::default();
			// set the new_custodian.
			updated_channel.custodian = new_custodian.clone();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// Update ChannelTransferAccepted storage.
			// remove the channel transfer accepted entry for the new custodian node.
			<ChannelTransferAccepted<T>>::remove(channel_id.clone(), new_custodian.clone());
			// remove the channel transfer accepted entry for the old custodian node.
			<ChannelTransferAccepted<T>>::remove(channel_id.clone(), signer.clone());

			// EMIT EVENTS //

			// Emit ChannelTransferred event.
			Self::deposit_event(Event::ChannelTransferred(channel_id, new_custodian));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel is archived by its custodian.
		#[pallet::call_index(11)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(13_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_archived(origin: OriginFor<T>, channel_id: u64) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel custodian node.
			ensure!(channel.custodian == signer, Error::<T>::CallForbidden);

			// check that the channel is not already archived.
			ensure!(channel.archived.eq(&false), Error::<T>::ChannelAlreadyArchived);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.archived = true;
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelArchived event.
			Self::deposit_event(Event::ChannelArchived(channel_id));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel is paused / unpaused by its configurator.
		#[pallet::call_index(12)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(14_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
		)]
		pub fn channel_pause_toggled(
			origin: OriginFor<T>,
			channel_id: u64,
			toggle_value: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// the configurator, or a governor through the namespace tree (an admin of an ancestor namespace).
			ensure!(Self::may_manage_seats(&signer, channel_id, &channel), Error::<T>::CallForbidden);

			// if the toggle_value is true, check that the channel is not already paused.
			// if the toggle_value is false, check that the channel is not already unpaused.
			if toggle_value {
				ensure!(channel.paused.eq(&false), Error::<T>::ChannelAlreadyPaused);
			} else {
				ensure!(channel.paused.eq(&true), Error::<T>::ChannelAlreadyUnpaused);
			}

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.paused = toggle_value;
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelPaused or ChannelUnpaused event.
			if toggle_value {
				Self::deposit_event(Event::ChannelPaused(channel_id));
			} else {
				Self::deposit_event(Event::ChannelUnpaused(channel_id));
			}

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A node is added to the channel's actant set by the channel's configurator.
		#[pallet::call_index(13)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
		)]
		pub fn node_added_to_channel_actant_set(
			origin: OriginFor<T>,
			channel_id: u64,
			actant_node: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the actant_node is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&actant_node), Error::<T>::InvalidNode);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// the configurator, or a governor through the namespace tree (an admin of an ancestor namespace).
			ensure!(Self::may_manage_seats(&signer, channel_id, &channel), Error::<T>::CallForbidden);

			// check that the actant_node is not already added to the channel's actant set.
			ensure!(
				channel.actants.contains(&actant_node) == false,
				Error::<T>::NodeAlreadyExistsInChannelActantSet
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			let bounded_existing_actants: BoundedVec<
				T::AccountId,
				T::MaxActantsPerChannel,
			> = updated_channel
				.actants
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?;
			let bounded_updated_actants: BoundedVec<
				T::AccountId,
				T::MaxActantsPerChannel,
			> = bounded_existing_actants
				.into_iter()
				.chain(Some(actant_node.clone()).into_iter())
				.collect::<Vec<_>>()
				.try_into()
				.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?;
			updated_channel.actants = bounded_updated_actants.into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// Record actant membership in the reverse index.
			Self::membership_add(&actant_node, channel_id, ROLE_ACTANT);

			// EMIT EVENTS //

			// Emit ChannelActantNodeAdded event.
			Self::deposit_event(Event::NodeAddedToChannelActantSet(channel_id, actant_node));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A node is removed from the channel's actant set by the channel's configurator.
		#[pallet::call_index(14)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
		)]
		pub fn node_removed_from_channel_actant_set(
			origin: OriginFor<T>,
			channel_id: u64,
			actant_node: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// the configurator, or a governor through the namespace tree (an admin of an ancestor namespace).
			ensure!(Self::may_manage_seats(&signer, channel_id, &channel), Error::<T>::CallForbidden);

			// check that the actant is already added to the channel's actant-set.
			ensure!(
				channel.actants.contains(&actant_node) == true,
				Error::<T>::NodeDoesNotExistInChannelActantSet
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			let bounded_existing_actants: BoundedVec<
				T::AccountId,
				T::MaxActantsPerChannel,
			> = updated_channel
				.actants
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?;
			let bounded_updated_actants: BoundedVec<
				T::AccountId,
				T::MaxActantsPerChannel,
			> = bounded_existing_actants
				.into_iter()
				.filter(|x| x != &actant_node)
				.collect::<Vec<_>>()
				.try_into()
				.map_err(|_| Error::<T>::MaxActantsPerChannelExceeded)?;
			updated_channel.actants = bounded_updated_actants.into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// Clear actant membership in the reverse index.
			Self::membership_remove(&actant_node, channel_id, ROLE_ACTANT);

			// EMIT EVENTS //

			// Emit NodeRemovedFromChannelActantSet event.
			Self::deposit_event(Event::NodeRemovedFromChannelActantSet(channel_id, actant_node));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A node is added to the channel's listener-set by the channel's configurator.
		#[pallet::call_index(15)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(19_000_000, 0)
				.saturating_add(Weight::from_parts(0, 527805))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(2))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
		)]
		pub fn node_added_to_channel_listener_set(
			origin: OriginFor<T>,
			channel_id: u64,
			listener: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the listener is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&listener), Error::<T>::InvalidNode);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// the configurator, a governor through the namespace tree, or — when this channel IS a namespace —
			// one of its own admins (actants): a namespace's admins manage its members (listeners).
			ensure!(
				Self::may_manage_seats(&signer, channel_id, &channel)
					|| (NamespaceChannels::<T>::get(channel_id) && channel.actants.contains(&signer)),
				Error::<T>::CallForbidden
			);

			// check that the listener is not already added to the channel's listener-set.
			ensure!(
				channel.listeners.contains(&listener) == false,
				Error::<T>::NodeAlreadyExistsInChannelListenerSet
			);

			// UPDATE STORAGE //

			// Verify Channels storage.
			let mut updated_channel = channel.clone();
			let bounded_existing_listeners: BoundedVec<
				T::AccountId,
				T::MaxListenersPerChannel,
			> = updated_channel
				.listeners
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?;
			let bounded_updated_listeners: BoundedVec<T::AccountId, T::MaxListenersPerChannel> =
				bounded_existing_listeners
					.into_iter()
					.chain(Some(listener.clone()).into_iter())
					.collect::<Vec<_>>()
					.try_into()
					.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?;
			updated_channel.listeners = bounded_updated_listeners.into();

			// Verify ChannelsPerListenerMap storage.
			let channels_per_listener_map: BoundedVec<u64, T::MaxChannelsPerNode> =
				ChannelsPerListenerMap::<T>::get(listener.clone());
			// add the channel_id to the channels_per_listener_map.
			let updated_channels_per_listener_map: BoundedVec<u64, T::MaxChannelsPerNode> =
				channels_per_listener_map
					.clone()
					.into_iter()
					.chain(Some(channel_id.clone()).into_iter())
					.collect::<Vec<_>>()
					.try_into()
					.map_err(|_| Error::<T>::MaxChannelsPerNodeExceeded)?;

			// Update Channels storage.
			<Channels<T>>::insert(channel_id.clone(), updated_channel);
			// update ChannelsPerListenerMap storage.
			ChannelsPerListenerMap::<T>::insert(listener.clone(), updated_channels_per_listener_map);

			// Record listener membership in the (scalable) reverse index.
			Self::membership_add(&listener, channel_id, ROLE_LISTENER);

			// EMIT EVENTS //

			// emit NodeAddedToChannelListenerSet event.
			Self::deposit_event(Event::NodeAddedToChannelListenerSet(channel_id, listener));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A node is removed from the channel's listener-set by the channel's configurator.
		#[pallet::call_index(16)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 527805))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(2))
				// the namespace governance walk: up to MAX_NAMESPACE_DEPTH parent links + ancestor channels.
				.saturating_add(T::DbWeight::get().reads(2 * MAX_NAMESPACE_DEPTH as u64 + 1))
		)]
		pub fn node_removed_from_channel_listener_set(
			origin: OriginFor<T>,
			channel_id: u64,
			listener: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// Get the channel.
			let channel = <Channels<T>>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// the configurator, a governor through the namespace tree, or — when this channel IS a namespace —
			// one of its own admins (actants): a namespace's admins manage its members (listeners).
			ensure!(
				Self::may_manage_seats(&signer, channel_id, &channel)
					|| (NamespaceChannels::<T>::get(channel_id) && channel.actants.contains(&signer)),
				Error::<T>::CallForbidden
			);

			// check that the listener is already added to the channel's listener-set.
			ensure!(
				channel.listeners.contains(&listener) == true,
				Error::<T>::NodeDoesNotExistInChannelListenerSet
			);

			// UPDATE STORAGE //

			// Verify Channels storage.
			let mut updated_channel = channel.clone();
			let bounded_existing_listeners: BoundedVec<
				T::AccountId,
				T::MaxListenersPerChannel,
			> = updated_channel
				.listeners
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?;
			let bounded_updated_listeners: BoundedVec<T::AccountId, T::MaxListenersPerChannel> =
				bounded_existing_listeners
					.into_iter()
					.filter(|x| x != &listener)
					.collect::<Vec<_>>()
					.try_into()
					.map_err(|_| Error::<T>::MaxListenersPerChannelExceeded)?;
			updated_channel.listeners = bounded_updated_listeners.into();

			// Verify ChannelsPerListenerMap storage.
			let channels_per_listener_map: BoundedVec<u64, T::MaxChannelsPerNode> =
				ChannelsPerListenerMap::<T>::get(listener.clone());
			// remove the channel_id from the channels_per_listener_map.
			let updated_channels_per_listener_map: BoundedVec<u64, T::MaxChannelsPerNode> =
				channels_per_listener_map
					.clone()
					.into_iter()
					.filter(|x| x != &channel_id)
					.collect::<Vec<_>>()
					.try_into()
					.map_err(|_| Error::<T>::MaxChannelsPerNodeExceeded)?;

			// Update Channels storage.
			<Channels<T>>::insert(channel_id.clone(), updated_channel);
			// update ChannelsPerListenerMap storage.
			ChannelsPerListenerMap::<T>::insert(listener.clone(), updated_channels_per_listener_map);

			// Clear listener membership in the reverse index.
			Self::membership_remove(&listener, channel_id, ROLE_LISTENER);

			// EMIT EVENTS //

			// emit NodeRemovedFromChannelListenerSet event.
			Self::deposit_event(Event::NodeRemovedFromChannelListenerSet(channel_id, listener));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's maker is updated by the channel's maker.
		#[pallet::call_index(17)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_maker_updated(
			origin: OriginFor<T>,
			channel_id: u64,
			new_maker: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the new_maker is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&new_maker), Error::<T>::InvalidNode);

			// SANITY CHECKS //

			// Get the channel.
			let channel = <Channels<T>>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel's maker.
			ensure!(channel.maker == signer, Error::<T>::CallForbidden);

			// UPDATE STORAGE //

			// Verify Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.maker = new_maker.clone();

			// Update Channels storage.
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// emit ChannelMakerUpdated event.
			Self::deposit_event(Event::ChannelMakerUpdated(channel_id, new_maker));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's metadata is updated by the channel's maker.
		#[pallet::call_index(18)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_metadata_updated(
			origin: OriginFor<T>,
			channel_id: u64,
			kuri: Vec<u8>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the kuri is not longer than the allowed limit.
			let bounded_kuri: BoundedVec<u8, T::MaxKuriLength> =
				kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel maker node.
			ensure!(channel.maker == signer, Error::<T>::CallForbidden);

			// check that the arikuri points to this channel.
			ensure!(
				Arikuris::<T>::contains_key(channel_id.clone(), bounded_kuri.clone()),
				Error::<T>::ArikuriNotFound
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.metadata = bounded_kuri.clone().into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelMetadataUpdated event.
			Self::deposit_event(Event::ChannelMetadataUpdated(channel_id, bounded_kuri.into()));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's functional metadata is updated by the channel's custodian or configurator.
		#[pallet::call_index(19)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_functional_metadata_updated(
			origin: OriginFor<T>,
			channel_id: u64,
			kuri: Vec<u8>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the kuri is not longer than the allowed limit.
			let bounded_kuri: BoundedVec<u8, T::MaxKuriLength> =
				kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel custodian node or is the configurator for
			// the channel.
			ensure!(
				channel.custodian == signer || channel.configurator == signer,
				Error::<T>::CallForbidden
			);

			// check that the arikuri points to this channel.
			ensure!(
				Arikuris::<T>::contains_key(channel_id.clone(), bounded_kuri.clone()),
				Error::<T>::ArikuriNotFound
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.functional_metadata = bounded_kuri.clone().into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelFunctionalMetadataUpdated event.
			Self::deposit_event(Event::ChannelFunctionalMetadataUpdated(channel_id, bounded_kuri.into()));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// COMPAT SHIM over `channel_commit_policy_set` — the v5 bool setter, preserved so
		/// pre-v6 clients keep working. `allowed == false` → `Granularity::Minimal`
		/// (commit+root-only); `allowed == true` → `Granularity::AdHoc` (legacy per-blob).
		/// Touches ONLY the granularity — `authorized_committer` and `max_anchor_lag`
		/// are preserved. New code should use call 35.
		#[pallet::call_index(33)]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_adhoc_arikuri_policy_set(
			origin: OriginFor<T>,
			channel_id: u64,
			allowed: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel custodian node or is the configurator for
			// the channel. An actant can NOT flip the policy — otherwise a delegated writer
			// could self-promote the channel to reject the other writers.
			ensure!(
				channel.custodian == signer || channel.configurator == signer,
				Error::<T>::CallForbidden
			);

			// UPDATE STORAGE //

			// Update Channels storage — granularity only; committer + lag preserved.
			let mut updated_channel = channel.clone();
			updated_channel.commit_policy.granularity =
				if allowed { Granularity::AdHoc } else { Granularity::Minimal };
			let new_policy = updated_channel.commit_policy.clone();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit BOTH events: the legacy bool event (pre-v6 watchers key on it) and the
			// full policy event (v6 watchers react to any policy change with flush+re-read).
			Self::deposit_event(Event::ChannelAdhocArikuriPolicySet(channel_id, allowed));
			Self::deposit_event(Event::ChannelCommitPolicySet(
				channel_id,
				new_policy.granularity,
				new_policy.authorized_committer,
				new_policy.max_anchor_lag,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// The channel's commit policy is set by the channel's custodian or configurator —
		/// the v6 successor to call 33. Sets all three axes atomically:
		/// - `granularity`: what is individually attested (see the dispatch table on the enum);
		/// - `authorized_committer`: `Some(addr)` = ONLY that address may advance the root
		///   (calls 23/34) or take the commit-thread lock (call 20) — the protected-branch
		///   write model; `None` = every-actant (today's CAS-raced model);
		/// - `max_anchor_lag`: the custodian's anchor-staleness bound in blocks for
		///   checkpointing books — recorded on-chain for off-chain watchers to alarm
		///   against, deliberately NOT dispatch-enforced (the chain cannot force an
		///   extrinsic to arrive, and rejecting a late anchor would be anti-productive).
		/// An actant can NOT set the policy — otherwise a delegated writer could
		/// self-promote to sole committer and reject the other writers.
		#[pallet::call_index(35)]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_commit_policy_set(
			origin: OriginFor<T>,
			channel_id: u64,
			granularity: Granularity,
			authorized_committer: Option<T::AccountId>,
			max_anchor_lag: Option<u32>,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel custodian node or is the configurator for
			// the channel (the call-33 gate exactly).
			ensure!(
				channel.custodian == signer || channel.configurator == signer,
				Error::<T>::CallForbidden
			);

			// UPDATE STORAGE //

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.commit_policy = ChannelCommitPolicy {
				granularity,
				authorized_committer: authorized_committer.clone(),
				max_anchor_lag,
			};
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelCommitPolicySet — one event carrying the whole new policy, so a
			// committer's watcher can react to a mid-window flip with flush + policy re-read.
			Self::deposit_event(Event::ChannelCommitPolicySet(
				channel_id,
				granularity,
				authorized_committer,
				max_anchor_lag,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's actant requests to lock the channel's custodian metadata commit thread
		/// to its address.
		#[pallet::call_index(20)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(16_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3869))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_custodian_metadata_commit_thread_lock_requested(
			origin: OriginFor<T>,
			channel_id: u64,
		) -> DispatchResult {
			// INPUT VALIDATION //

			let signer = ensure_signed(origin)?;
			
			// check that the signer is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the signer is a committe_node for the channel.
			ensure!(channel.actants.contains(&signer) == true, Error::<T>::CallForbidden);
			// single-committer channel: only the authorized committer may take the lock —
			// the lock is part of the commit path, and the write model guards the whole path.
			if let Some(ref committer) = channel.commit_policy.authorized_committer {
				ensure!(&signer == committer, Error::<T>::NotAuthorizedCommitter);
			}
			// get the channel_custodian_metadata_commit_thread if it exists.
			let channel_custodian_metadata_commit_thread =
				<ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone());

			let now = <frame_system::Pallet<T>>::block_number();
			let mut updated_channel_custodian_metadata_commit_thread;
			// check if the channel_custodian_metadata_commit_thread exists.
			if channel_custodian_metadata_commit_thread != None {
				updated_channel_custodian_metadata_commit_thread =
					channel_custodian_metadata_commit_thread.unwrap();
				// If locked, the lock may be taken over only once it is stale (held longer
				// than CommitLockTtl) — so a crashed holder can't freeze the book forever.
				if updated_channel_custodian_metadata_commit_thread.locked_by != Default::default() {
					let stale = match <CommitLockAcquiredAt<T>>::get(channel_id.clone()) {
						Some(a) => now > a + T::CommitLockTtl::get(),
						None => true,
					};
					ensure!(stale, Error::<T>::ChannelCustodianMetadataCommitThreadAlreadyLocked);
				}
				updated_channel_custodian_metadata_commit_thread.locked_by = Some(signer.clone());
			} else {
				updated_channel_custodian_metadata_commit_thread =
					ChannelCustodianMetadataCommitThreadInfo {
						channel_id: channel_id.clone(),
						latest_commit_kuri: Default::default(),
						latest_commit_transaction_hash: Default::default(),
						scribe: Default::default(),
						locked_by: Some(signer.clone()),
						latest_commit_block_number: Default::default(),
						latest_commit_size: Default::default(),
					};
			}
			// Record when the lock was (re)acquired, for stale-takeover.
			<CommitLockAcquiredAt<T>>::insert(channel_id.clone(), now);

			// UPDATE STORAGE //

			// Update ChannelCustodianMetadataCommitThreads storage.
			<ChannelCustodianMetadataCommitThreads<T>>::insert(
				channel_id.clone(),
				updated_channel_custodian_metadata_commit_thread,
			);

			// EMIT EVENTS //

			// Emit ChannelCustodianMetadataCommitThreadLockRequested event.
			Self::deposit_event(Event::ChannelCustodianMetadataCommitThreadLockRequested(
				channel_id, signer,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's actant requests to release the lock on the channel's custodian metadata
		/// commit thread from its address.
		#[pallet::call_index(21)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(17_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3869))
				.saturating_add(T::DbWeight::get().reads(3))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_custodian_metadata_commit_thread_lock_release_requested(
			origin: OriginFor<T>,
			channel_id: u64,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the signer is an actant for the channel.
			ensure!(channel.actants.contains(&signer) == true, Error::<T>::CallForbidden);
			// get the channel_custodian_metadata_commit_thread if it exists.
			let channel_custodian_metadata_commit_thread =
				<ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone())
					.ok_or(Error::<T>::ChannelCustodianMetadataCommitThreadNotFound)?;

			// ensure that the signer is the locked_by address.
			ensure!(
				channel_custodian_metadata_commit_thread.locked_by == Some(signer.clone()),
				Error::<T>::ChannelCustodianMetadataCommitThreadNotLockedByNode
			);

			// UPDATE STORAGE //

			// Update ChannelCustodianMetadataCommitThreads storage.
			let mut updated_channel_custodian_metadata_commit_thread =
				channel_custodian_metadata_commit_thread.clone();
			updated_channel_custodian_metadata_commit_thread.locked_by = Default::default();
			<ChannelCustodianMetadataCommitThreads<T>>::insert(
				channel_id.clone(),
				updated_channel_custodian_metadata_commit_thread,
			);

			// EMIT EVENTS //

			// Emit ChannelCustodianMetadataCommitThreadLockReleased event.
			Self::deposit_event(Event::ChannelCustodianMetadataCommitThreadLockReleased(
				channel_id, signer,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// The root releases the lock on a channel's custodian metadata commit thread.
		#[pallet::call_index(22)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(14_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3869))
				.saturating_add(T::DbWeight::get().reads(2))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn force_release_channel_custodian_metadata_commit_thread_lock(
			origin: OriginFor<T>,
			channel_id: u64,
			node: T::AccountId,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is root.
			ensure_root(origin)?;

			// SANITY CHECKS //

			// get the channel.
			let _channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// get the channel_custodian_metadata_commit_thread if it exists.
			let channel_custodian_metadata_commit_thread =
				<ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone())
					.ok_or(Error::<T>::ChannelCustodianMetadataCommitThreadNotFound)?;

			// ensure that the node is the locked_by address.
			ensure!(
				channel_custodian_metadata_commit_thread.locked_by == Some(node.clone()),
				Error::<T>::ChannelCustodianMetadataCommitThreadNotLockedByNode
			);

			// UPDATE STORAGE //

			// Update ChannelCustodianMetadataCommitThreads storage.
			let mut updated_channel_custodian_metadata_commit_thread =
				channel_custodian_metadata_commit_thread.clone();
			updated_channel_custodian_metadata_commit_thread.locked_by = Default::default();
			<ChannelCustodianMetadataCommitThreads<T>>::insert(
				channel_id.clone(),
				updated_channel_custodian_metadata_commit_thread,
			);

			// EMIT EVENTS //

			// Emit ChannelCustodianMetadataCommitThreadLockReleased event.
			Self::deposit_event(Event::ChannelCustodianMetadataCommitThreadLockReleased(
				channel_id, node,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's custodian metadata is updated by the channel's custodian or actant
		/// (on a single-committer channel: ONLY the authorized committer). Writes the
		/// commit's own kuris (to_kuri + commit_kuri) as arikuris itself, idempotently,
		/// after the from_kuri CAS passes. On every non-AdHoc granularity no commit-thread
		/// lock is required — the CAS is the sole write serializer — so a commit is this
		/// ONE extrinsic.
		#[pallet::call_index(23)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(22_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(6))
				.saturating_add(T::DbWeight::get().writes(6))
		)]
		pub fn channel_custodian_metadata_updated(
			origin: OriginFor<T>,
			channel_id: u64,
			from_kuri: Vec<u8>,
			to_kuri: Vec<u8>,
			commit_kuri: Vec<u8>,
			commit_transaction_hash: T::Hash,
			commit_block_number: BlockNumberFor<T>,
			commit_size: u64,
			release_lock: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that from_kuri is not longer than the allowed limit.
			let bounded_from_kuri: BoundedVec<u8, T::MaxKuriLength> =
				from_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the to_kuri is not longer than the allowed limit.
			let bounded_to_kuri: BoundedVec<u8, T::MaxKuriLength> =
				to_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the commit_kuri is not longer than the allowed limit.
			let bounded_commit_kuri: BoundedVec<u8, T::MaxKuriLength> =
				commit_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the commit's own kuris are non-empty (only from_kuri may be
			// empty — the first-anchor sentinel): this call WRITES them as arikuris.
			ensure!(!bounded_to_kuri.is_empty(), Error::<T>::EmptyKuriRejected);
			ensure!(!bounded_commit_kuri.is_empty(), Error::<T>::EmptyKuriRejected);

			// check that the commit_size is not longer than the allowed limit.
			ensure!(commit_size <= T::MaxCommitSize::get(), Error::<T>::MaxCommitSizeExceeded);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel's custodian or actant.
			ensure!(
				channel.custodian == signer ||
					channel.actants.contains(&signer) == true,
				Error::<T>::CallForbidden
			);
			// single-committer channel: only the authorized committer may advance the root.
			// STRICT — even the custodian commits through the committer (or reassigns the
			// role via `channel_commit_policy_set` first); the protected-branch model.
			if let Some(ref committer) = channel.commit_policy.authorized_committer {
				ensure!(&signer == committer, Error::<T>::NotAuthorizedCommitter);
			}
			// if channel custodian metadata is set, ensure that the bounded_from_kuri is the same as
			// the channel's custodian_metadata.
			if channel.custodian_metadata != Default::default() {
				ensure!(
					channel.custodian_metadata == bounded_from_kuri.clone().into(),
					Error::<T>::ChannelCustodianMetadataMismatch
				);
			}

			// The commit's own kuris (root + commit object) are written by this call
			// itself, idempotently — a pre-existing kuri (e.g. filed standalone by an
			// old-style client, or landed by a re-driven commit) is a no-op. When an
			// INSERT is actually needed, the channel must admit the write (un-archived,
			// un-paused) — matching what `arikuri_added` would have enforced.
			if !Arikuris::<T>::contains_key(channel_id.clone(), bounded_to_kuri.clone()) ||
				!Arikuris::<T>::contains_key(channel_id.clone(), bounded_commit_kuri.clone())
			{
				ensure!(channel.archived.eq(&false), Error::<T>::ChannelAlreadyArchived);
				ensure!(channel.paused.eq(&false), Error::<T>::ChannelAlreadyPaused);
			}

			// get the channel_custodian_metadata_commit_thread.
			// On an AdHoc (legacy) channel the historical lock protocol still applies:
			// the thread must exist and be locked by the signer (old clients race on
			// standalone arikuri writes, so the lock still serializes them). On every
			// other tier there is NO standalone write to serialize — Minimal admits no
			// ad-hoc arikuris at all, and Content/Detailed are batch-only (call 24
			// rejected) — so the from_kuri CAS above is the sole mutex, no lock is
			// required, and the thread record is created on first commit.
			let channel_custodian_metadata_commit_thread = if channel.commit_policy.granularity ==
				Granularity::AdHoc
			{
				let thread = <ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone())
					.ok_or(Error::<T>::ChannelCustodianMetadataCommitThreadNotFound)?;

				// ensure that the channel_custodian_metadata_commit_thread is locked by the signer.
				ensure!(
					thread.locked_by == Some(signer.clone()),
					Error::<T>::ChannelCustodianMetadataCommitThreadNotLockedByNode
				);
				thread
			} else {
				<ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone()).unwrap_or(
					ChannelCustodianMetadataCommitThreadInfo {
						channel_id: channel_id.clone(),
						latest_commit_kuri: Default::default(),
						latest_commit_transaction_hash: Default::default(),
						scribe: Default::default(),
						locked_by: Default::default(),
						latest_commit_block_number: Default::default(),
						latest_commit_size: Default::default(),
					},
				)
			};

			// UPDATE STORAGE //

			// ALL ensures have passed (CAS included) — record the commit's arikuris.
			// Ordering matters: the CAS ran first, so a stale-base commit never lands
			// its kuris (the whole dispatch would have aborted above).
			Self::ensure_arikuri(channel_id.clone(), &bounded_to_kuri);
			Self::ensure_arikuri(channel_id.clone(), &bounded_commit_kuri);

			// Update ChannelCustomMetadataCommitThreads storage.
			let mut updated_channel_custodian_metadata_commit_thread =
				channel_custodian_metadata_commit_thread.clone();
			updated_channel_custodian_metadata_commit_thread.latest_commit_kuri = bounded_commit_kuri
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;
			updated_channel_custodian_metadata_commit_thread.latest_commit_transaction_hash =
				Some(commit_transaction_hash.clone());
			if release_lock {
				updated_channel_custodian_metadata_commit_thread.locked_by = Default::default();
			}
			updated_channel_custodian_metadata_commit_thread.scribe = Some(signer.clone());
			updated_channel_custodian_metadata_commit_thread.latest_commit_block_number =
				Some(commit_block_number.clone());
			updated_channel_custodian_metadata_commit_thread.latest_commit_size = Some(commit_size);

			<ChannelCustodianMetadataCommitThreads<T>>::insert(
				channel_id.clone(),
				updated_channel_custodian_metadata_commit_thread,
			);

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.custodian_metadata = bounded_to_kuri.clone().into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelCustodianMetadataUpdated event.
			Self::deposit_event(Event::ChannelCustodianMetadataUpdated(
				channel_id,
				bounded_from_kuri.into(),
				bounded_to_kuri.into(),
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// A channel's custodian metadata is updated by the channel's custodian or actant
		/// (on a single-committer channel: ONLY the authorized committer), carrying a
		/// batch of arikuris that lands atomically with the root advance — the whole
		/// commit (leaves + commit object + root + CAS'd root advance) in ONE extrinsic.
		/// Accepted on `Content`/`Detailed`/`AdHoc` granularities; a `Minimal`
		/// (commit+root-only) channel has no batch to carry and uses the plain call.
		/// Per-kuri writes are idempotent
		/// (a leaf already filed standalone is a no-op), and no commit-thread lock is
		/// required — the from_kuri CAS serializes the root advance; a concurrent
		/// old-style locked writer simply loses the CAS and retries. Declared weight
		/// scales with the actual batch length.
		#[pallet::call_index(34)]
		#[pallet::weight(
			Weight::from_parts(22_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(6))
				.saturating_add(T::DbWeight::get().writes(6))
				.saturating_add(
					T::DbWeight::get().reads_writes(
						arikuris.len() as u64,
						2u64.saturating_mul(arikuris.len() as u64),
					)
				)
		)]
		pub fn channel_custodian_metadata_updated_with_arikuris(
			origin: OriginFor<T>,
			channel_id: u64,
			from_kuri: Vec<u8>,
			to_kuri: Vec<u8>,
			commit_kuri: Vec<u8>,
			arikuris: Vec<Vec<u8>>,
			commit_transaction_hash: T::Hash,
			commit_block_number: BlockNumberFor<T>,
			commit_size: u64,
			release_lock: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that from_kuri is not longer than the allowed limit.
			let bounded_from_kuri: BoundedVec<u8, T::MaxKuriLength> =
				from_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the to_kuri is not longer than the allowed limit.
			let bounded_to_kuri: BoundedVec<u8, T::MaxKuriLength> =
				to_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the commit_kuri is not longer than the allowed limit.
			let bounded_commit_kuri: BoundedVec<u8, T::MaxKuriLength> =
				commit_kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// check that the batch is not longer than the allowed limit.
			ensure!(
				arikuris.len() <= T::MaxArikurisPerCommit::get() as usize,
				Error::<T>::MaxArikurisPerCommitExceeded
			);

			// check that the commit's own kuris are non-empty (only from_kuri may be
			// empty — the first-anchor sentinel): this call WRITES them as arikuris.
			ensure!(!bounded_to_kuri.is_empty(), Error::<T>::EmptyKuriRejected);
			ensure!(!bounded_commit_kuri.is_empty(), Error::<T>::EmptyKuriRejected);

			// check that every batched kuri is non-empty and not longer than the allowed limit.
			let mut bounded_arikuris: Vec<Kuri<T>> = Vec::with_capacity(arikuris.len());
			for kuri in arikuris {
				let bounded: BoundedVec<u8, T::MaxKuriLength> =
					kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;
				ensure!(!bounded.is_empty(), Error::<T>::EmptyKuriRejected);
				bounded_arikuris.push(bounded);
			}

			// check that the commit_size is not longer than the allowed limit.
			ensure!(commit_size <= T::MaxCommitSize::get(), Error::<T>::MaxCommitSizeExceeded);

			// SANITY CHECKS //

			// get the channel.
			let channel = Channels::<T>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel's custodian or actant.
			ensure!(
				channel.custodian == signer ||
					channel.actants.contains(&signer) == true,
				Error::<T>::CallForbidden
			);

			// single-committer channel: only the authorized committer may advance the root
			// (the batch call advances it too). STRICT — see the plain call's guard.
			if let Some(ref committer) = channel.commit_policy.authorized_committer {
				ensure!(&signer == committer, Error::<T>::NotAuthorizedCommitter);
			}

			// check that the channel's granularity admits a batch — Minimal is
			// commit+root-only (no batch to carry); Content/Detailed/AdHoc all batch.
			ensure!(
				channel.commit_policy.granularity != Granularity::Minimal,
				Error::<T>::AdHocArikuriRejected
			);

			// Check that the channel is not archived.
			ensure!(channel.archived.eq(&false), Error::<T>::ChannelAlreadyArchived);
			// check that the channel is not paused.
			ensure!(channel.paused.eq(&false), Error::<T>::ChannelAlreadyPaused);

			// if channel custodian metadata is set, ensure that the bounded_from_kuri is the same as
			// the channel's custodian_metadata (the CAS — a STRICT failure, never relaxed;
			// the idempotency below applies only to the per-kuri writes).
			if channel.custodian_metadata != Default::default() {
				ensure!(
					channel.custodian_metadata == bounded_from_kuri.clone().into(),
					Error::<T>::ChannelCustodianMetadataMismatch
				);
			}

			// get the channel_custodian_metadata_commit_thread, creating it on first commit —
			// no lock is required for the batch call (the CAS serializes the root advance).
			let channel_custodian_metadata_commit_thread =
				<ChannelCustodianMetadataCommitThreads<T>>::get(channel_id.clone()).unwrap_or(
					ChannelCustodianMetadataCommitThreadInfo {
						channel_id: channel_id.clone(),
						latest_commit_kuri: Default::default(),
						latest_commit_transaction_hash: Default::default(),
						scribe: Default::default(),
						locked_by: Default::default(),
						latest_commit_block_number: Default::default(),
						latest_commit_size: Default::default(),
					},
				);

			// UPDATE STORAGE //

			// ALL ensures have passed (CAS included) — land the whole commit atomically:
			// the batched arikuris, the commit object, and the root, each idempotently.
			for kuri in bounded_arikuris.iter() {
				Self::ensure_arikuri(channel_id.clone(), kuri);
			}
			Self::ensure_arikuri(channel_id.clone(), &bounded_to_kuri);
			Self::ensure_arikuri(channel_id.clone(), &bounded_commit_kuri);

			// Update ChannelCustodianMetadataCommitThreads storage.
			let mut updated_channel_custodian_metadata_commit_thread =
				channel_custodian_metadata_commit_thread.clone();
			updated_channel_custodian_metadata_commit_thread.latest_commit_kuri = bounded_commit_kuri
				.clone()
				.try_into()
				.map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;
			updated_channel_custodian_metadata_commit_thread.latest_commit_transaction_hash =
				Some(commit_transaction_hash.clone());
			// Only the signer's OWN lock may be released here — a lock-free batch writer
			// must not clear a legacy locked writer's hold mid-flight.
			if release_lock &&
				updated_channel_custodian_metadata_commit_thread.locked_by ==
					Some(signer.clone())
			{
				updated_channel_custodian_metadata_commit_thread.locked_by = Default::default();
			}
			updated_channel_custodian_metadata_commit_thread.scribe = Some(signer.clone());
			updated_channel_custodian_metadata_commit_thread.latest_commit_block_number =
				Some(commit_block_number.clone());
			updated_channel_custodian_metadata_commit_thread.latest_commit_size = Some(commit_size);

			<ChannelCustodianMetadataCommitThreads<T>>::insert(
				channel_id.clone(),
				updated_channel_custodian_metadata_commit_thread,
			);

			// Update Channels storage.
			let mut updated_channel = channel.clone();
			updated_channel.custodian_metadata = bounded_to_kuri.clone().into();
			<Channels<T>>::insert(channel_id.clone(), updated_channel);

			// EMIT EVENTS //

			// Emit ChannelCustodianMetadataUpdated event (same event as the plain call —
			// downstream watchers key on the root advance, not on how the leaves arrived).
			Self::deposit_event(Event::ChannelCustodianMetadataUpdated(
				channel_id,
				bounded_from_kuri.into(),
				bounded_to_kuri.into(),
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		////// ARIKuri FUNCTIONS //////

		/// A new arikuri is added by a channel's actant.
		#[pallet::call_index(24)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(
			Weight::from_parts(18_000_000, 0)
				.saturating_add(Weight::from_parts(0, 4030))
				.saturating_add(T::DbWeight::get().reads(4))
				.saturating_add(T::DbWeight::get().writes(2))
		)]
		pub fn arikuri_added(origin: OriginFor<T>, kuri: Vec<u8>, channel_id: u64) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the code is not longer than the allowed limit.
			let bounded_code: BoundedVec<u8, T::MaxKuriLength> =
				kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// SANITY CHECKS //

			// check that the arikuri does not already exist.
			ensure!(
				Arikuris::<T>::get(channel_id.clone(), bounded_code.clone()) == None,
				Error::<T>::ArikuriAlreadyAdded
			);

			// get the channel.
			let channel = <Channels<T>>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the signer is the channel's actant.
			ensure!(
				channel.actants.contains(&signer) == true,
				Error::<T>::NodeDoesNotExistInChannelActantSet
			);
			// Check that the channel is not archived.
			ensure!(channel.archived.eq(&false), Error::<T>::ChannelAlreadyArchived);
			// check that the channel is not paused.
			ensure!(channel.paused.eq(&false), Error::<T>::ChannelAlreadyPaused);
			// check that the channel admits STANDALONE arikuris — AdHoc (legacy) only.
			// Minimal admits none; Content/Detailed are batch-only: on a disciplined
			// channel every attestation rides a commit, so the standalone entrypoint
			// (the legacy loophole) is closed.
			ensure!(
				channel.commit_policy.granularity == Granularity::AdHoc,
				Error::<T>::AdHocArikuriRejected
			);

			// UPDATE STORAGE //

			// create a new arikuri.
			let new_arikuri = ArikuriInfo {
				kuri: bounded_code.clone(),
				channel_id: channel_id.clone(),
				deleted: false,
			};

			// update Arikuris storage.
			Arikuris::<T>::insert(channel_id.clone(), bounded_code.clone(), new_arikuri);

			// update TotalArikuris storage.
			TotalArikuris::<T>::mutate(channel_id.clone(), |total_arikuris| *total_arikuris += 1);

			// EMIT EVENTS //

			// emit ArikuriCreated event.
			Self::deposit_event(Event::ArikuriCreated(channel_id, bounded_code));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// An arikuri is deleted by a channel's configurator.
		#[pallet::call_index(25)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(10_000 + T::DbWeight::get().writes(1).ref_time())]
		pub fn arikuri_deleted(
			origin: OriginFor<T>,
			kuri: Vec<u8>,
			channel_id: u64,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is added to the scribe-set.
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the code is not longer than the allowed limit.
			let bounded_arikuri: BoundedVec<u8, T::MaxKuriLength> =
				kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// SANITY CHECKS //

			// get the channel.
			let channel = <Channels<T>>::get(channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;

			// check that the signer is the channel's configurator.
			ensure!(channel.configurator == signer, Error::<T>::CallForbidden);

			// Check that the channel is not archived.
			ensure!(channel.archived.eq(&false), Error::<T>::ChannelAlreadyArchived);

			// check that the channel is not paused.
			ensure!(channel.paused.eq(&false), Error::<T>::ChannelAlreadyPaused);

			// get the arikuri.
			let arikuri = Arikuris::<T>::get(channel_id.clone(), bounded_arikuri.clone())
				.ok_or(Error::<T>::ArikuriNotFound)?;
			// check that the arikuri is not already deleted.
			ensure!(arikuri.deleted.eq(&false), Error::<T>::ArikuriAlreadyDeleted);

			// UPDATE STORAGE //

			// mark the arikuri as deleted.
			let mut deleted_arikuri = arikuri;
			deleted_arikuri.deleted = true;

			// update Arikuris storage.
			Arikuris::<T>::insert(channel_id.clone(), bounded_arikuri.clone(), deleted_arikuri);

			// EMIT EVENTS //

			// emit ArikuriDeleted event.
			Self::deposit_event(Event::ArikuriDeleted(channel_id, bounded_arikuri));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// Arikuri transfers are accepted by a recipient channel's custodian.
		#[pallet::call_index(26)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(10_000 + T::DbWeight::get().writes(1).ref_time())]
		pub fn arikuri_transfers_accepted(
			origin: OriginFor<T>,
			kuris: Kuris<T>,
			from_channel_id: u64,
			to_channel_id: u64,
		) -> DispatchResult {
			// INPUT VALIDATION //

			let signer = ensure_signed(origin)?;

			// check that the signer is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the kuris are not longer than the allowed limit.
			let bounded_kuris: BoundedVec<
				BoundedVec<u8, T::MaxKuriLength>,
				T::MaxArikurisToTransfer,
			> = kuris.try_into().map_err(|_| Error::<T>::MaxTransferableArikurisLimitExceeded)?;

			// SANITY CHECKS //

			// get the from channel.
			let from_channel =
				Channels::<T>::get(from_channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the from_channel is not archived.
			ensure!(from_channel.archived.eq(&false), Error::<T>::FromChannelAlreadyArchived);
			// check that the from_channel is not paused.
			ensure!(from_channel.paused.eq(&false), Error::<T>::FromChannelAlreadyPaused);

			// get the to channel.
			let to_channel =
				Channels::<T>::get(to_channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the to_channel is not archived.
			ensure!(to_channel.archived.eq(&false), Error::<T>::ToChannelAlreadyArchived);
			// check that the to_channel is not paused.
			ensure!(to_channel.paused.eq(&false), Error::<T>::ToChannelAlreadyPaused);
			// check that signer is a configurator for the to channel.
			ensure!(to_channel.configurator == signer, Error::<T>::CallForbidden);

			// loop through the kuris.
			for kuri in bounded_kuris.clone() {
				// check that the kuri is not longer than the allowed limit.
				let bounded_kuri: BoundedVec<u8, T::MaxKuriLength> =
					kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

				// get the arikuri.
				let arikuri = Arikuris::<T>::get(from_channel_id.clone(), bounded_kuri.clone())
					.ok_or(Error::<T>::ArikuriNotFound)?;
				// check that the arikuri is not already deleted.
				ensure!(arikuri.deleted.eq(&false), Error::<T>::ArikuriAlreadyDeleted);

				// UPDATE STORAGE //

				// Update ArikuriTransferAccepted storage.
				ArikuriTransferAccepted::<T>::insert(
					to_channel_id.clone(),
					bounded_kuri.clone(),
					true,
				);
			}

			// EMIT EVENTS //

			// emit ArikuriTransferAccepted event.
			Self::deposit_event(Event::ArikuriTransferAccepted(
				from_channel_id,
				to_channel_id,
				bounded_kuris,
				signer,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// Arikuris are transferred from one channel to another by the configurator of the from
		/// channel.
		#[pallet::call_index(27)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(10_000 + T::DbWeight::get().writes(1).ref_time())]
		pub fn arikuris_transferred(
			origin: OriginFor<T>,
			kuris: Kuris<T>,
			from_channel_id: u64,
			to_channel_id: u64,
		) -> DispatchResult {
			// INPUT VALIDATION //

			let signer = ensure_signed(origin)?;

			// check that the signer is added to the scribe-set.
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);

			// check that the kuri list is valid.
			let bounded_kuris: BoundedVec<
				BoundedVec<u8, T::MaxKuriLength>,
				T::MaxArikurisToTransfer,
			> = kuris.try_into().map_err(|_| Error::<T>::MaxTransferableArikurisLimitExceeded)?;

			// SANITY CHECKS //

			// get the from channel.
			let from_channel =
				Channels::<T>::get(from_channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the from_channel is not archived.
			ensure!(from_channel.archived.eq(&false), Error::<T>::FromChannelAlreadyArchived);
			// check that the from_channel is not paused.
			ensure!(from_channel.paused.eq(&false), Error::<T>::FromChannelAlreadyPaused);
			// ensure that the signer is a configurator for the from channel.
			ensure!(from_channel.configurator == signer, Error::<T>::CallForbidden);

			// get the to channel.
			let to_channel =
				Channels::<T>::get(to_channel_id.clone()).ok_or(Error::<T>::ChannelNotFound)?;
			// check that the to_channel is not archived.
			ensure!(to_channel.archived.eq(&false), Error::<T>::ToChannelAlreadyArchived);
			// check that the to_channel is not paused.
			ensure!(to_channel.paused.eq(&false), Error::<T>::ToChannelAlreadyPaused);

			// loop through the kuris.
			for kuri in bounded_kuris.clone() {
				// check that the kuri is not longer than the allowed limit.
				let bounded_kuri: BoundedVec<u8, T::MaxKuriLength> =
					kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

				// get the arikuri.
				let arikuri = Arikuris::<T>::get(from_channel_id.clone(), bounded_kuri.clone())
					.ok_or(Error::<T>::ArikuriNotFound)?;
				// check that the arikuri is not already deleted.
				ensure!(arikuri.deleted.eq(&false), Error::<T>::ArikuriAlreadyDeleted);

				// check that the arikuri transfer has been accepted.
				ensure!(
					ArikuriTransferAccepted::<T>::get(to_channel_id.clone(), bounded_kuri.clone())
						.eq(&true),
					Error::<T>::ArikuriTransferNotAccepted
				);

				// UPDATE STORAGE //

				// Update Arikuris storage.
				let transferred_arikuri = ArikuriInfo {
					kuri: bounded_kuri.clone(),
					channel_id: to_channel_id.clone(),
					deleted: false,
				};

				// create a new arikuri for to_channel_id.
				Arikuris::<T>::insert(
					to_channel_id.clone(),
					bounded_kuri.clone(),
					transferred_arikuri,
				);
				// delete the arikuri for from_channel_id.
				Arikuris::<T>::remove(from_channel_id.clone(), bounded_kuri.clone());
			}

			// UPDATE STORAGE (contd) //
			// increment TotalArikuris storage for to_channel_id by length of bounded_kuris.
			TotalArikuris::<T>::mutate(to_channel_id.clone(), |total_arikuris| {
				*total_arikuris += bounded_kuris.len() as u64
			});
			// decrement TotalArikuris storage for from_channel_id by length of bounded_kuris.
			TotalArikuris::<T>::mutate(from_channel_id.clone(), |total_arikuris| {
				*total_arikuris -= bounded_kuris.len() as u64
			});

			// EMIT EVENTS //

			// emit ArikurisTransferred event.
			Self::deposit_event(Event::ArikurisTransferred(
				from_channel_id,
				to_channel_id,
				bounded_kuris,
			));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/// An arikuri is updated by the root.
		#[pallet::call_index(28)]
		// #[pallet::weight((10_000 + T::DbWeight::get().writes(1).ref_time(), Pays::No))]
		#[pallet::weight(10_000 + T::DbWeight::get().writes(1).ref_time())]
		pub fn force_update_arikuri(
			origin: OriginFor<T>,
			kuri: Vec<u8>,
			channel_id: u64,
			deleted: bool,
		) -> DispatchResult {
			// INPUT VALIDATION //

			// check that the signer is the root.
			ensure_root(origin)?;

			// check that the kuri is not longer than the allowed limit.
			let bounded_kuri: BoundedVec<u8, T::MaxKuriLength> =
				kuri.try_into().map_err(|_| Error::<T>::MaxKuriLengthExceeded)?;

			// SANITY CHECKS //

			// check that the arikuri exists.
			ensure!(
				Arikuris::<T>::contains_key(channel_id.clone(), bounded_kuri.clone()),
				Error::<T>::ArikuriNotFound
			);

			// UPDATE STORAGE //

			// Update Arikuris storage.
			let updated_arikuri =
				ArikuriInfo { kuri: bounded_kuri.clone(), channel_id: channel_id.clone(), deleted };

			Arikuris::<T>::insert(channel_id.clone(), bounded_kuri.clone(), updated_arikuri);

			// EMIT EVENTS //

			// emit ArikuriUpdatedByRoot event.
			Self::deposit_event(Event::ArikuriUpdatedByRoot(bounded_kuri));

			// RETURN SUCCESSFUL DISPATCHRESULT //
			Ok(())
		}

		/////// NAMESPACE FUNCTIONS ///////
		//
		// A namespace is a channel that holds other channels. Its actants are its ADMINS, and they govern
		// every channel below it, recursively: they manage seats and configurators, place channels, and
		// seal. The chain's custodian node (the channel's custodian, still in the custodian-set) keeps
		// root authority over its own channels. Each act is a signed extrinsic, so delegation is enforced
		// by the chain itself, not by a server.

		/// Mark (true) or unmark (false) a channel as a namespace. By the chain's custodian node that is its
		/// custodian, or a governor above it — never by its configurator alone: marking gives the channel's
		/// actants the power to create channels in the custodian's custody, so the custodian (or the
		/// namespace tree it chartered) must opt in. A namespace with children cannot be unmarked.
		#[pallet::call_index(36)]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(T::DbWeight::get().reads(3 + 2 * MAX_NAMESPACE_DEPTH as u64 + 1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_namespace_marked(
			origin: OriginFor<T>,
			channel_id: u64,
			is_namespace: bool,
		) -> DispatchResult {
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);
			let channel = Channels::<T>::get(channel_id).ok_or(Error::<T>::ChannelNotFound)?;
			ensure!(
				Self::is_chain_custodian(&signer, &channel)
					|| Self::is_namespace_governor(&signer, channel_id),
				Error::<T>::CallForbidden
			);
			ensure!(
				NamespaceChannels::<T>::get(channel_id) != is_namespace,
				Error::<T>::NamespaceStateUnchanged
			);
			if !is_namespace {
				ensure!(
					NamespaceChildCount::<T>::get(channel_id) == 0,
					Error::<T>::NamespaceHasChildren
				);
				NamespaceChannels::<T>::remove(channel_id);
			} else {
				NamespaceChannels::<T>::insert(channel_id, true);
			}
			Self::deposit_event(Event::ChannelNamespaceMarked(channel_id, is_namespace));
			Ok(())
		}

		/// Place a channel under a namespace (`Some(parent)`), or take it back to the root (`None`).
		///
		/// Only a channel with NO children moves (this keeps the depth invariant; move the children
		/// first). Who may move it:
		/// - the chain's custodian node that is its custodian: anywhere, including back to the root and
		///   (the only way) from the root into a namespace;
		/// - a governor, only WITHIN the subtree it governs: the new parent must be one of the namespaces
		///   through which the signer governs the channel, or below one of them. So no admin can pull a
		///   channel out from under the admins above it, and a configurator can never move its channel.
		///
		/// Everyone, the custodian included, also needs the right to place under the target (its custodian,
		/// configurator, admins, or a governor above it). The target must be a namespace, not archived, not
		/// the channel itself, and shallower than MAX_NAMESPACE_DEPTH.
		#[pallet::call_index(37)]
		#[pallet::weight(
			Weight::from_parts(20_000_000, 0)
				.saturating_add(T::DbWeight::get().reads(
					6 + 5 * MAX_NAMESPACE_DEPTH as u64 + 2
				))
				.saturating_add(T::DbWeight::get().writes(3))
		)]
		pub fn channel_parent_set(
			origin: OriginFor<T>,
			channel_id: u64,
			parent: Option<u64>,
		) -> DispatchResult {
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);
			let channel = Channels::<T>::get(channel_id).ok_or(Error::<T>::ChannelNotFound)?;
			let custodian = Self::is_chain_custodian(&signer, &channel);
			let governs_through = Self::governing_ancestors(&signer, channel_id);
			ensure!(custodian || !governs_through.is_empty(), Error::<T>::CallForbidden);
			ensure!(ChannelParent::<T>::get(channel_id) != parent, Error::<T>::NamespaceStateUnchanged);
			ensure!(
				NamespaceChildCount::<T>::get(channel_id) == 0,
				Error::<T>::NamespaceHasChildren
			);
			match parent {
				None => ensure!(custodian, Error::<T>::CallForbidden),
				Some(p) => {
					let parent_info = Self::ensure_valid_parent(channel_id, p)?;
					// everyone, the custodian included, needs the right to place under the destination
					// (on a chain with several custodians, one cannot squat in another's namespace)
					ensure!(Self::may_place_under(&signer, p, &parent_info), Error::<T>::CallForbidden);
					if !custodian {
						// the destination must stay inside a subtree the signer governs the channel through
						let mut within = Self::namespace_ancestors(p, MAX_NAMESPACE_DEPTH);
						within.push(p);
						ensure!(
							governs_through.iter().any(|g| within.contains(g)),
							Error::<T>::CallForbidden
						);
					}
				},
			}
			Self::write_parent(channel_id, parent);
			Ok(())
		}

		/// Seal (true) or unseal (false) a channel: a sealed channel inherits governance but not
		/// membership (see `ChannelSealed`). By a governor above it, or the chain's custodian node that is
		/// its custodian.
		#[pallet::call_index(38)]
		#[pallet::weight(
			Weight::from_parts(15_000_000, 0)
				.saturating_add(T::DbWeight::get().reads(4 + 2 * MAX_NAMESPACE_DEPTH as u64 + 1))
				.saturating_add(T::DbWeight::get().writes(1))
		)]
		pub fn channel_sealed_set(
			origin: OriginFor<T>,
			channel_id: u64,
			sealed: bool,
		) -> DispatchResult {
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);
			let channel = Channels::<T>::get(channel_id).ok_or(Error::<T>::ChannelNotFound)?;
			ensure!(
				Self::is_chain_custodian(&signer, &channel)
					|| Self::is_namespace_governor(&signer, channel_id),
				Error::<T>::CallForbidden
			);
			ensure!(ChannelSealed::<T>::get(channel_id) != sealed, Error::<T>::NamespaceStateUnchanged);
			if sealed {
				ChannelSealed::<T>::insert(channel_id, true);
			} else {
				ChannelSealed::<T>::remove(channel_id);
			}
			Self::deposit_event(Event::ChannelSealedSet(channel_id, sealed));
			Ok(())
		}

		/// Create a channel directly under a namespace — the delegated form of `channel_added`. The signer
		/// needs the right to place under `parent` (its custodian, configurator, admins, or a governor above
		/// it); it does NOT need to be in the custodian-set. The new channel's custodian AND maker are the
		/// parent's custodian — exactly as `channel_added` makes them (the chain's custodian node keeps
		/// custody of every channel in its tree, and no admin keeps a role that outlives their removal);
		/// `configurator` must be a scribe.
		#[pallet::call_index(39)]
		#[pallet::weight(
			Weight::from_parts(25_000_000, 0)
				.saturating_add(Weight::from_parts(0, 3514))
				.saturating_add(T::DbWeight::get().reads(
					8 + 3 * MAX_NAMESPACE_DEPTH as u64 + 2
				))
				.saturating_add(T::DbWeight::get().writes(7))
		)]
		pub fn channel_added_under(
			origin: OriginFor<T>,
			parent: u64,
			configurator: T::AccountId,
		) -> DispatchResult {
			let signer = ensure_signed(origin)?;
			ensure!(Self::is_node_in_scribe_set(&signer), Error::<T>::CallForbidden);
			ensure!(Self::is_node_in_scribe_set(&configurator), Error::<T>::InvalidNode);
			// channel ids start at 1, so 0 never appears in the parent's ancestry.
			let parent_info = Self::ensure_valid_parent(0, parent)?;
			ensure!(Self::may_place_under(&signer, parent, &parent_info), Error::<T>::CallForbidden);
			let channel_id = Self::create_channel(parent_info.custodian.clone(), configurator)?;
			Self::write_parent(channel_id, Some(parent));
			Ok(())
		}
	}
}
