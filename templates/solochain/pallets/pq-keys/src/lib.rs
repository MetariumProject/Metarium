//! # pallet-pq-keys — bind a quantum-safe signing key to an existing account
//!
//! A Substrate address *is* its sr25519 public key, so a large enough quantum computer could sign
//! for every account. This pallet lets an account attach an ML-DSA-87 (FIPS 204) public key to the
//! **same address**, while sr25519 is still unbroken. A key bound before that day can be trusted
//! after it; a key bound after it cannot, because an attacker could bind their own. Binding is the
//! step on a deadline, and nothing that names an account changes.
//!
//! What this pallet does (runtime 109):
//! - [`Pallet::bind`]: the account attaches a key. Two signatures over the same `bind` statement:
//!   the new key's (ML-DSA-87, proof of possession) and the **account's own key** (sr25519 /
//!   ed25519 / ecdsa, as `MultiSignature`). The second is what makes it the owner's act: a signed
//!   origin alone is not enough, because Root can dispatch as any account (`sudo_as`) and must not
//!   be able to bind a key of its choosing to someone else's account. Only once: a bound account
//!   changes its key with `rotate`. An account without a key of its own (a multisig) cannot bind;
//!   its members do.
//! - [`Pallet::rotate`]: replace the bound key. Needs a signature from the **currently bound** key,
//!   so a forged sr25519 origin alone cannot move it.
//! - [`Pallet::revoke`]: remove the binding. Needs the bound key's signature too.
//! - [`Pallet::set_binding_open`]: governance closes (or re-opens) new bindings. Closing is the
//!   cutover step for binding; `rotate` and `revoke` keep working because they are PQ-authorised.
//!
//! Since runtime 110 the bound key can also authorise a transaction:
//! - [`Pallet::dispatch_as`]: dispatch a call as the account, with **both** the account's own
//!   signature and the bound key's over the same statement. It is sent as a *general* transaction
//!   and authorised by the [`AuthorizeBoundKey`] transaction extension, which hands a normal signed
//!   origin to the rest of the pipeline: nonce, era, fee, tip and metadata-hash checks are the
//!   standard ones. Plain signed transactions are unchanged.
//! - [`Pallet::set_pq_only`]: an account refuses its own plain signed transactions, so that only
//!   `dispatch_as` acts for it. Off for every account until that account turns it on, from inside a
//!   `dispatch_as`; turned off the same way. Root can still dispatch as any account.
//!
//! Root's own reach is a prerequisite, not something this pallet can fix: Root can replace the
//! runtime or write storage directly. Root's signatories must therefore be quantum-safe (bound, and
//! later `pq_only`) before the day, like every other privileged account.
//!
//! There is deliberately **no Root override** on a binding: Root is itself reached through sr25519
//! keys, so a Root path that could rebind or unbind an account would be the forgeable door this
//! pallet exists to close. A lost ML-DSA key is replaced with `rotate` from its backup, or, while
//! binding is open, `revoke` then `bind`.
//!
//! ## What is signed
//!
//! Every ML-DSA-87 signature uses the FIPS 204 context string [`CONTEXT`] (pure ML-DSA, not
//! HashML-DSA) over the SCALE encoding of a statement that names its action, the chain's genesis
//! hash, the account and the account's current **epoch** ([`Epochs`]). The epoch goes up by one on
//! every bind, rotate and revoke and never resets, so each statement can be used exactly once and a
//! proof cannot be replayed on another chain, for another account, or after the binding changed.
//!
//! | action  | signer        | message (SCALE)                                                       |
//! |---------|---------------|-----------------------------------------------------------------------|
//! | bind    | the new key **and** the account's key | `(b"bind", genesis, who, scheme, epoch, blake2_256(pk))` |
//! | rotate  | the bound key | `(b"rotate", genesis, who, epoch, old_pk_hash, new_scheme, new_pk_hash)` |
//! | rotate  | the new key   | the `bind` statement for the new key at the same epoch                |
//! | revoke  | the bound key | `(b"revoke", genesis, who, epoch, pk_hash)`                           |
//! | dispatch_as | the bound key **and** the account's key | `(b"dispatch_as", genesis, who, epoch, nonce, pk_hash, payload_hash)` |
//!
//! `payload_hash` is `blake2_256` of the bytes a plain signed transaction carrying the inner call
//! would sign: `call ++ extra ++ additional_signed` (era, nonce, tip, metadata-hash mode; then spec
//! version, transaction version, genesis hash, era block hash, metadata hash). It is always hashed
//! here, whatever its length. `nonce` (a little-endian `u32`) is the transaction's own nonce, named
//! again so that a spent statement can be refused before its signatures are checked.
//! `dispatch_as` does not move the epoch (the account nonce is its
//! replay protection), but a statement signed under one epoch dies with it.
//!
//! The account's signature on `bind` and `dispatch_as` may be over the statement itself or over it wrapped as
//! `<Bytes>…</Bytes>` (what browser wallets' `signRaw` produces).
//!
//! `b"…"` is a SCALE byte string (compact length prefix), `genesis` is the 32-byte genesis hash,
//! `who` the 32-byte account, `scheme` one byte ([`PqScheme`]), `epoch` a little-endian `u32`.
//! [`Pallet::bind_message`], [`Pallet::rotate_message`], [`Pallet::revoke_message`] and
//! [`Pallet::dispatch_message`] build them.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

pub use extension::{AuthorizeBoundKey, INVALID_KEY_MISMATCH, INVALID_NOT_BOUND, INVALID_PQ_ONLY};
pub use pallet::*;
pub use weights::WeightInfo;

mod extension;

#[cfg(test)]
mod mock;

#[cfg(test)]
mod tests;

#[cfg(feature = "runtime-benchmarks")]
mod benchmarking;

pub mod weights;

/// Makes an account with a key of its own, and that key's signatures, for the benchmarks.
#[cfg(feature = "runtime-benchmarks")]
pub trait BenchmarkHelper<AccountId, Signature> {
	/// An account whose key can sign (the same one every call).
	fn owner() -> AccountId;
	/// `who`'s signature over `message`.
	fn sign(who: &AccountId, message: &[u8]) -> Signature;
}

/// The helper for a runtime whose accounts are `AccountId32` and signatures `MultiSignature`: an
/// sr25519 key generated in the benchmark keystore.
#[cfg(feature = "runtime-benchmarks")]
pub struct KeystoreSr25519;

#[cfg(feature = "runtime-benchmarks")]
const BENCH_KEY: sp_core::crypto::KeyTypeId = sp_core::crypto::KeyTypeId(*b"pqkb");

#[cfg(feature = "runtime-benchmarks")]
impl BenchmarkHelper<sp_runtime::AccountId32, sp_runtime::MultiSignature> for KeystoreSr25519 {
	fn owner() -> sp_runtime::AccountId32 {
		sp_io::crypto::sr25519_generate(BENCH_KEY, Some(b"//PqKeysBench".to_vec())).into()
	}
	fn sign(who: &sp_runtime::AccountId32, message: &[u8]) -> sp_runtime::MultiSignature {
		let public = sp_core::sr25519::Public::from_raw(*who.as_ref());
		sp_io::crypto::sr25519_sign(BENCH_KEY, &public, message)
			.expect("the benchmark key is in the keystore")
			.into()
	}
}

/// The FIPS 204 context string for every signature this pallet checks.
pub const CONTEXT: &[u8] = b"metarium/pq-keys/v1";

/// An ML-DSA-87 public key, encoded (FIPS 204 `pkEncode`).
pub const MLDSA87_PK_LEN: u32 = 2592;
/// An ML-DSA-87 signature, encoded (FIPS 204 `sigEncode`).
pub const MLDSA87_SIG_LEN: u32 = 4627;

/// Verify an ML-DSA-87 signature. Every malformed input is a plain `false`: a key or signature of
/// the wrong length, a signature whose hint encoding is invalid, or a signature that does not match.
pub fn verify_mldsa87(pk: &[u8], message: &[u8], context: &[u8], signature: &[u8]) -> bool {
	use ml_dsa::{EncodedVerifyingKey, MlDsa87, Signature, VerifyingKey};
	let Ok(enc) = EncodedVerifyingKey::<MlDsa87>::try_from(pk) else { return false };
	let Ok(sig) = Signature::<MlDsa87>::try_from(signature) else { return false };
	VerifyingKey::<MlDsa87>::decode(&enc).verify_with_context(message, context, &sig)
}

#[frame_support::pallet]
pub mod pallet {
	use super::*;
	use alloc::boxed::Box;
	use codec::Encode;
	use frame_support::{
		dispatch::{GetDispatchInfo, PostDispatchInfo},
		pallet_prelude::*,
		BoundedVec,
	};
	use frame_system::pallet_prelude::*;
	use sp_runtime::{
		traits::{Dispatchable, IdentifyAccount, Verify, Zero},
		DispatchErrorWithPostInfo,
	};

	const STORAGE_VERSION: StorageVersion = StorageVersion::new(1);

	#[pallet::pallet]
	#[pallet::storage_version(STORAGE_VERSION)]
	pub struct Pallet<T>(_);

	#[pallet::config]
	pub trait Config: frame_system::Config {
		/// The overarching event type.
		#[allow(deprecated)]
		type RuntimeEvent: From<Event<Self>> + IsType<<Self as frame_system::Config>::RuntimeEvent>;
		/// The overarching call type: what `dispatch_as` carries.
		type RuntimeCall: Parameter
			+ Dispatchable<RuntimeOrigin = Self::RuntimeOrigin, PostInfo = PostDispatchInfo>
			+ GetDispatchInfo
			+ From<frame_system::Call<Self>>;
		/// Who may open or close new bindings (Root on a Metarium chain).
		type AdminOrigin: EnsureOrigin<Self::RuntimeOrigin>;
		/// The signature an account's own key makes (the runtime's `MultiSignature`). `bind` needs
		/// one from the account over the bind statement.
		type OwnerSignature: Parameter + Verify<Signer: IdentifyAccount<AccountId = Self::AccountId>>;
		/// Weights for this pallet's calls.
		type WeightInfo: WeightInfo;
		/// Makes an account with a key of its own, and its signatures, for the benchmarks.
		#[cfg(feature = "runtime-benchmarks")]
		type BenchmarkHelper: BenchmarkHelper<Self::AccountId, Self::OwnerSignature>;
	}

	/// A quantum-safe signature scheme. One byte on the wire; a new scheme is a new variant, never a
	/// change to an existing one.
	#[derive(
		Clone, Copy, Encode, Decode, DecodeWithMemTracking, Eq, PartialEq, RuntimeDebug, TypeInfo,
		MaxEncodedLen,
	)]
	pub enum PqScheme {
		/// ML-DSA-87 (FIPS 204), pure, with the context string [`CONTEXT`].
		#[codec(index = 0)]
		MlDsa87,
	}

	impl PqScheme {
		pub fn pk_len(&self) -> u32 {
			match self {
				PqScheme::MlDsa87 => MLDSA87_PK_LEN,
			}
		}

		pub fn verify(&self, pk: &[u8], message: &[u8], signature: &[u8]) -> bool {
			match self {
				PqScheme::MlDsa87 => verify_mldsa87(pk, message, CONTEXT, signature),
			}
		}
	}

	/// An account's bound key: its scheme, the blake2-256 hash of the encoded public key, and the
	/// block it was bound at. The key itself is in the `bind`/`rotate` extrinsic and is published by
	/// its owner (principal `enc_keys[]` / proofs); anyone can check it against `pk_hash`.
	#[derive(Clone, Encode, Decode, Eq, PartialEq, RuntimeDebug, TypeInfo, MaxEncodedLen)]
	pub struct Binding<BlockNumber> {
		pub scheme: PqScheme,
		pub pk_hash: [u8; 32],
		pub bound_at: BlockNumber,
	}

	/// The encoded public key in a call. Sized for the largest scheme; each scheme checks its exact
	/// length.
	pub type PublicKeyOf = BoundedVec<u8, ConstU32<MLDSA87_PK_LEN>>;
	/// The encoded signature in a call.
	pub type SignatureOf = BoundedVec<u8, ConstU32<MLDSA87_SIG_LEN>>;

	/// Account → its bound quantum-safe key.
	#[pallet::storage]
	pub type Bindings<T: Config> =
		StorageMap<_, Blake2_128Concat, T::AccountId, Binding<BlockNumberFor<T>>, OptionQuery>;

	/// Account → how many times its binding has changed. Every signed statement names the current
	/// epoch, so each one can be used once. Never reset, not even by `revoke`.
	#[pallet::storage]
	pub type Epochs<T: Config> = StorageMap<_, Blake2_128Concat, T::AccountId, u32, ValueQuery>;

	#[pallet::type_value]
	pub fn DefaultBindingOpen() -> bool {
		true
	}

	/// Whether new bindings are accepted. Open from genesis (and on an upgraded chain, where the
	/// value has never been written); governance closes it at cutover.
	#[pallet::storage]
	pub type BindingOpen<T: Config> = StorageValue<_, bool, ValueQuery, DefaultBindingOpen>;

	/// The account whose bound key authorised the transaction now being applied. Set by
	/// [`AuthorizeBoundKey`] just before the call, taken by `dispatch_as`, cleared after it: never
	/// present between transactions (one refused after it was set is rolled back whole).
	#[pallet::storage]
	#[pallet::whitelist_storage]
	pub type Authorized<T: Config> = StorageValue<_, T::AccountId, OptionQuery>;

	/// The account whose `dispatch_as` is running its inner call now: what `set_pq_only` checks.
	/// Never present between transactions.
	#[pallet::storage]
	#[pallet::whitelist_storage]
	pub type Dispatching<T: Config> = StorageValue<_, T::AccountId, OptionQuery>;

	/// Accounts whose plain signed transactions are refused. Empty until an account adds itself.
	#[pallet::storage]
	pub type PqOnly<T: Config> = StorageMap<_, Blake2_128Concat, T::AccountId, (), OptionQuery>;

	#[pallet::event]
	#[pallet::generate_deposit(pub(super) fn deposit_event)]
	pub enum Event<T: Config> {
		/// A quantum-safe key was bound to an account.
		Bound { who: T::AccountId, scheme: PqScheme, pk_hash: [u8; 32], epoch: u32 },
		/// An account's bound key was replaced.
		Rotated { who: T::AccountId, scheme: PqScheme, pk_hash: [u8; 32], epoch: u32 },
		/// An account's binding was removed.
		Revoked { who: T::AccountId, pk_hash: [u8; 32], epoch: u32 },
		/// New bindings were opened or closed.
		BindingOpenSet { open: bool },
		/// A call authorised by an account's bound key was dispatched as that account and succeeded.
		DispatchedAs { who: T::AccountId, pk_hash: [u8; 32] },
		/// An account turned the refusal of its plain signed transactions on or off.
		PqOnlySet { who: T::AccountId, on: bool },
	}

	#[pallet::error]
	pub enum Error<T> {
		/// New bindings are closed.
		BindingClosed,
		/// The account already has a bound key; replace it with `rotate`.
		AlreadyBound,
		/// The account has no bound key.
		NotBound,
		/// The public key has the wrong length for its scheme.
		BadKeyLength,
		/// The key given does not hash to the bound key.
		KeyMismatch,
		/// The new key's proof of possession does not verify.
		BadProof,
		/// The bound key's signature does not verify.
		BadSignature,
		/// The new key is the key already bound.
		SameKey,
		/// The account's epoch would overflow.
		EpochOverflow,
		/// The account's own key did not sign the bind statement.
		BadOwnerSignature,
		/// `dispatch_as` was reached without the bound key's authorisation: inside another call, or
		/// in a plain signed transaction. Also `set_pq_only` outside the account's `dispatch_as`.
		NotAuthorized,
		/// The account is `pq_only`: without its key it could sign nothing. Turn that off first.
		PqOnlyAccount,
	}

	#[pallet::call]
	impl<T: Config> Pallet<T> {
		/// Bind a quantum-safe public key to the signing account. `proof` is the new key's signature
		/// over [`Pallet::bind_message`] at the account's current epoch, and `owner_signature` the
		/// account's own key's signature over the same statement.
		#[pallet::call_index(0)]
		#[pallet::weight(T::WeightInfo::bind())]
		pub fn bind(
			origin: OriginFor<T>,
			scheme: PqScheme,
			pk: PublicKeyOf,
			proof: SignatureOf,
			owner_signature: T::OwnerSignature,
		) -> DispatchResult {
			let who = ensure_signed(origin)?;
			// Cheap checks first: a refused bind costs no ML-DSA verification.
			ensure!(BindingOpen::<T>::get(), Error::<T>::BindingClosed);
			ensure!(!Bindings::<T>::contains_key(&who), Error::<T>::AlreadyBound);
			ensure!(pk.len() as u32 == scheme.pk_len(), Error::<T>::BadKeyLength);
			let epoch = Epochs::<T>::get(&who);
			let next = epoch.checked_add(1).ok_or(Error::<T>::EpochOverflow)?;
			let pk_hash = sp_io::hashing::blake2_256(&pk);
			let msg = Self::bind_message(&who, scheme, epoch, &pk_hash);
			// The account's own key first (a host call, far cheaper than ML-DSA).
			ensure!(Self::owner_signed(&who, &msg, &owner_signature), Error::<T>::BadOwnerSignature);
			ensure!(scheme.verify(&pk, &msg, &proof), Error::<T>::BadProof);

			Bindings::<T>::insert(
				&who,
				Binding { scheme, pk_hash, bound_at: frame_system::Pallet::<T>::block_number() },
			);
			Epochs::<T>::insert(&who, next);
			// A flag left from an earlier key says nothing about this one.
			PqOnly::<T>::remove(&who);
			Self::deposit_event(Event::Bound { who, scheme, pk_hash, epoch: next });
			Ok(())
		}

		/// Replace the bound key. `old_pk` must be the bound key, `old_signature` its signature over
		/// [`Pallet::rotate_message`], and `new_proof` the new key's signature over
		/// [`Pallet::bind_message`] for the new key, both at the current epoch. Works while binding
		/// is closed: it is authorised by the bound key.
		#[pallet::call_index(1)]
		#[pallet::weight(T::WeightInfo::rotate())]
		pub fn rotate(
			origin: OriginFor<T>,
			old_pk: PublicKeyOf,
			old_signature: SignatureOf,
			new_scheme: PqScheme,
			new_pk: PublicKeyOf,
			new_proof: SignatureOf,
		) -> DispatchResult {
			let who = ensure_signed(origin)?;
			let bound = Bindings::<T>::get(&who).ok_or(Error::<T>::NotBound)?;
			let old_hash = sp_io::hashing::blake2_256(&old_pk);
			ensure!(old_hash == bound.pk_hash, Error::<T>::KeyMismatch);
			ensure!(new_pk.len() as u32 == new_scheme.pk_len(), Error::<T>::BadKeyLength);
			let new_hash = sp_io::hashing::blake2_256(&new_pk);
			ensure!(new_hash != bound.pk_hash, Error::<T>::SameKey);
			let epoch = Epochs::<T>::get(&who);
			let next = epoch.checked_add(1).ok_or(Error::<T>::EpochOverflow)?;

			let rot = Self::rotate_message(&who, epoch, &old_hash, new_scheme, &new_hash);
			ensure!(bound.scheme.verify(&old_pk, &rot, &old_signature), Error::<T>::BadSignature);
			let pop = Self::bind_message(&who, new_scheme, epoch, &new_hash);
			ensure!(new_scheme.verify(&new_pk, &pop, &new_proof), Error::<T>::BadProof);

			Bindings::<T>::insert(
				&who,
				Binding {
					scheme: new_scheme,
					pk_hash: new_hash,
					bound_at: frame_system::Pallet::<T>::block_number(),
				},
			);
			Epochs::<T>::insert(&who, next);
			Self::deposit_event(Event::Rotated {
				who,
				scheme: new_scheme,
				pk_hash: new_hash,
				epoch: next,
			});
			Ok(())
		}

		/// Remove the binding. `pk` must be the bound key and `signature` its signature over
		/// [`Pallet::revoke_message`] at the current epoch. The account can bind again only while
		/// binding is open. Refused while the account is `pq_only`.
		#[pallet::call_index(2)]
		#[pallet::weight(T::WeightInfo::revoke())]
		pub fn revoke(origin: OriginFor<T>, pk: PublicKeyOf, signature: SignatureOf) -> DispatchResult {
			let who = ensure_signed(origin)?;
			let bound = Bindings::<T>::get(&who).ok_or(Error::<T>::NotBound)?;
			ensure!(!Self::is_pq_only(&who), Error::<T>::PqOnlyAccount);
			let pk_hash = sp_io::hashing::blake2_256(&pk);
			ensure!(pk_hash == bound.pk_hash, Error::<T>::KeyMismatch);
			let epoch = Epochs::<T>::get(&who);
			let next = epoch.checked_add(1).ok_or(Error::<T>::EpochOverflow)?;
			let msg = Self::revoke_message(&who, epoch, &pk_hash);
			ensure!(bound.scheme.verify(&pk, &msg, &signature), Error::<T>::BadSignature);

			Bindings::<T>::remove(&who);
			Epochs::<T>::insert(&who, next);
			Self::deposit_event(Event::Revoked { who, pk_hash, epoch: next });
			Ok(())
		}

		/// Open or close new bindings (governance).
		#[pallet::call_index(3)]
		#[pallet::weight(T::WeightInfo::set_binding_open())]
		pub fn set_binding_open(origin: OriginFor<T>, open: bool) -> DispatchResult {
			T::AdminOrigin::ensure_origin(origin)?;
			BindingOpen::<T>::put(open);
			Self::deposit_event(Event::BindingOpenSet { open });
			Ok(())
		}

		/// Dispatch `call` as `account`, authorised by the account's own key **and** its bound key.
		///
		/// Only valid as the outermost call of a general transaction. `owner_signature` and
		/// `signature` are checked by [`AuthorizeBoundKey`], not here: both are over
		/// [`Pallet::dispatch_message`]. The account pays the usual fee and uses its usual nonce,
		/// which `nonce` repeats: it lets a spent statement be refused before its signatures.
		/// The outcome is the inner call's: its error, its actual weight, whether it pays.
		#[pallet::call_index(4)]
		#[pallet::weight({
			let info = call.get_dispatch_info();
			(T::WeightInfo::dispatch_as().saturating_add(info.call_weight), info.class, info.pays_fee)
		})]
		pub fn dispatch_as(
			origin: OriginFor<T>,
			account: T::AccountId,
			nonce: T::Nonce,
			call: Box<<T as Config>::RuntimeCall>,
			pk: PublicKeyOf,
			owner_signature: T::OwnerSignature,
			signature: SignatureOf,
		) -> DispatchResultWithPostInfo {
			let _ = (nonce, pk, owner_signature, signature);
			let who = ensure_signed(origin.clone())?;
			// Taken, not read: one authorisation, one dispatch, and none left for a nested one.
			ensure!(
				who == account && Authorized::<T>::take().as_ref() == Some(&who),
				Error::<T>::NotAuthorized
			);
			// Read before the call, which may itself rotate or revoke the key.
			let pk_hash = Bindings::<T>::get(&who).ok_or(Error::<T>::NotBound)?.pk_hash;

			let info = call.get_dispatch_info();
			// The origin keeps its filters: `call` is held to what the account could call directly.
			Dispatching::<T>::put(&who);
			let result = call.dispatch(origin);
			Dispatching::<T>::kill();
			let actual_weight = |post: &PostDispatchInfo| {
				Some(T::WeightInfo::dispatch_as().saturating_add(post.calc_actual_weight(&info)))
			};
			match result {
				Ok(post) => {
					Self::deposit_event(Event::DispatchedAs { who, pk_hash });
					Ok(PostDispatchInfo {
						actual_weight: actual_weight(&post),
						pays_fee: post.pays_fee,
					})
				},
				Err(e) => Err(DispatchErrorWithPostInfo {
					post_info: PostDispatchInfo {
						actual_weight: actual_weight(&e.post_info),
						pays_fee: e.post_info.pays_fee,
					},
					error: e.error,
				}),
			}
		}

		/// Refuse (or accept again) the signing account's plain signed transactions.
		///
		/// Only inside a `dispatch_as` of the same account, in both directions: turning it on is
		/// thereby also proof that the bound key and the client that uses it work.
		#[pallet::call_index(5)]
		#[pallet::weight(T::WeightInfo::set_pq_only())]
		pub fn set_pq_only(origin: OriginFor<T>, on: bool) -> DispatchResult {
			let who = ensure_signed(origin)?;
			ensure!(Dispatching::<T>::get().as_ref() == Some(&who), Error::<T>::NotAuthorized);
			if on {
				PqOnly::<T>::insert(&who, ());
			} else {
				PqOnly::<T>::remove(&who);
			}
			Self::deposit_event(Event::PqOnlySet { who, on });
			Ok(())
		}
	}

	impl<T: Config> Pallet<T> {
		/// Whether `who`'s plain signed transactions are refused. Only while a key is bound:
		/// `revoke` keeps the two together, but a runtime without that rule may have run in between.
		pub fn is_pq_only(who: &T::AccountId) -> bool {
			PqOnly::<T>::contains_key(who) && Bindings::<T>::contains_key(who)
		}

		/// Whether `who`'s own key signed `message`, as is or wrapped in `<Bytes>…</Bytes>`.
		pub fn owner_signed(who: &T::AccountId, message: &[u8], signature: &T::OwnerSignature) -> bool {
			if signature.verify(message, who) {
				return true;
			}
			let mut wrapped = alloc::vec::Vec::with_capacity(message.len() + 15);
			wrapped.extend_from_slice(b"<Bytes>");
			wrapped.extend_from_slice(message);
			wrapped.extend_from_slice(b"</Bytes>");
			signature.verify(&wrapped[..], who)
		}

		/// The chain's genesis hash, as `CheckGenesis` reads it.
		pub fn genesis_hash() -> T::Hash {
			frame_system::Pallet::<T>::block_hash(BlockNumberFor::<T>::zero())
		}

		/// The statement a new key signs to prove possession (`bind`, and the new key in `rotate`).
		pub fn bind_message(
			who: &T::AccountId,
			scheme: PqScheme,
			epoch: u32,
			pk_hash: &[u8; 32],
		) -> alloc::vec::Vec<u8> {
			(&b"bind"[..], Self::genesis_hash(), who, scheme, epoch, pk_hash).encode()
		}

		/// The statement the bound key signs to hand over to a new key.
		pub fn rotate_message(
			who: &T::AccountId,
			epoch: u32,
			old_pk_hash: &[u8; 32],
			new_scheme: PqScheme,
			new_pk_hash: &[u8; 32],
		) -> alloc::vec::Vec<u8> {
			(&b"rotate"[..], Self::genesis_hash(), who, epoch, old_pk_hash, new_scheme, new_pk_hash)
				.encode()
		}

		/// The statement the bound key signs to remove the binding.
		pub fn revoke_message(
			who: &T::AccountId,
			epoch: u32,
			pk_hash: &[u8; 32],
		) -> alloc::vec::Vec<u8> {
			(&b"revoke"[..], Self::genesis_hash(), who, epoch, pk_hash).encode()
		}

		/// The statement both keys sign to dispatch a call. `payload_hash` is `blake2_256` of what
		/// a plain signed transaction carrying the inner call would sign.
		pub fn dispatch_message(
			who: &T::AccountId,
			epoch: u32,
			nonce: T::Nonce,
			pk_hash: &[u8; 32],
			payload_hash: &[u8; 32],
		) -> alloc::vec::Vec<u8> {
			(&b"dispatch_as"[..], Self::genesis_hash(), who, epoch, nonce, pk_hash, payload_hash)
				.encode()
		}
	}
}
