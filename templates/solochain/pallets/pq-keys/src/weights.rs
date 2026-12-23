//! Weights for `pallet_pq_keys`.
//!
//! PROVISIONAL, hand-set and deliberately high: these are not benchmark output yet. One ML-DSA-87
//! verification is budgeted at 10 ms of ref time (a native verify takes well under 1 ms; Wasm is
//! slower, and an under-charged verify would be a spam lever). Replace them with the output of
//!
//! ```text
//! frame-omni-bencher v1 benchmark pallet --runtime <solochain runtime wasm> \
//!     --pallet pallet_pq_keys --extrinsic '*' --output templates/solochain/pallets/pq-keys/src/weights.rs
//! ```
//!
//! on reference hardware before a chain relies on the fees.

#![cfg_attr(rustfmt, rustfmt_skip)]
#![allow(unused_parens)]
#![allow(unused_imports)]
#![allow(missing_docs)]

use frame_support::{traits::Get, weights::{constants::RocksDbWeight, Weight}};
use core::marker::PhantomData;

/// Ref time budgeted for one ML-DSA-87 verification (10 ms).
pub const MLDSA87_VERIFY_REF_TIME: u64 = 10_000_000_000;
/// Ref time budgeted for checking the account's own signature on `bind`: up to two
/// sr25519/ed25519/ecdsa verifications (as is, and `<Bytes>`-wrapped), 0.5 ms.
pub const OWNER_VERIFY_REF_TIME: u64 = 500_000_000;
/// Ref time budgeted per byte of a `dispatch_as` payload: encoded, measured and hashed (10 ns).
pub const PAYLOAD_BYTE_REF_TIME: u64 = 10_000;
/// Proof size for a `Bindings` + `Epochs` read (two map entries with their keys).
pub const BINDING_PROOF_SIZE: u64 = 3_600;

pub trait WeightInfo {
	fn bind() -> Weight;
	fn rotate() -> Weight;
	fn revoke() -> Weight;
	fn set_binding_open() -> Weight;
	/// `dispatch_as` itself, without the call it carries or the signature checks.
	fn dispatch_as() -> Weight;
	/// `AuthorizeBoundKey` on a `dispatch_as` whose signed payload is `l` bytes.
	fn authorize_bound_key(l: u32) -> Weight;
	fn set_pq_only() -> Weight;
	/// `AuthorizeBoundKey` on every other transaction.
	fn check_pq_only() -> Weight;
}

/// The runtime's weights.
pub struct SubstrateWeight<T>(PhantomData<T>);
impl<T: frame_system::Config> WeightInfo for SubstrateWeight<T> {
	/// Reads `BindingOpen`, `Bindings`, `Epochs`; writes those two and `PqOnly`; one ML-DSA and one owner verify.
	fn bind() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(3_u64))
			.saturating_add(T::DbWeight::get().writes(3_u64))
	}
	/// Reads `Bindings`, `Epochs`; writes `Bindings`, `Epochs`; two verifies.
	fn rotate() -> Weight {
		Weight::from_parts(2 * MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(2_u64))
			.saturating_add(T::DbWeight::get().writes(2_u64))
	}
	/// Reads `Bindings`, `Epochs`, `PqOnly`; writes `Bindings`, `Epochs`; one verify.
	fn revoke() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(3_u64))
			.saturating_add(T::DbWeight::get().writes(2_u64))
	}
	/// Writes `BindingOpen`.
	fn set_binding_open() -> Weight {
		Weight::from_parts(10_000_000, 0)
			.saturating_add(T::DbWeight::get().writes(1_u64))
	}
	/// Reads `Bindings`; the authorisation marker is whitelisted. The inner call is added by the caller.
	fn dispatch_as() -> Weight {
		Weight::from_parts(50_000_000, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(1_u64))
	}
	/// Reads the account, `Bindings`, `Epochs` and the genesis hash; hashes the key and the payload; one owner and one ML-DSA verify.
	fn authorize_bound_key(l: u32) -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(Weight::from_parts(PAYLOAD_BYTE_REF_TIME, 0).saturating_mul(l.into()))
			.saturating_add(T::DbWeight::get().reads(4_u64))
	}
	/// Writes `PqOnly`; the running-dispatch marker is whitelisted.
	fn set_pq_only() -> Weight {
		Weight::from_parts(40_000_000, 0)
			.saturating_add(T::DbWeight::get().writes(1_u64))
	}
	/// Reads `PqOnly`, and `Bindings` for an account in it.
	fn check_pq_only() -> Weight {
		Weight::from_parts(15_000_000, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(2_u64))
	}
}

// For tests and for runtimes without benchmarks.
impl WeightInfo for () {
	fn bind() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(3_u64))
			.saturating_add(RocksDbWeight::get().writes(3_u64))
	}
	fn rotate() -> Weight {
		Weight::from_parts(2 * MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(2_u64))
			.saturating_add(RocksDbWeight::get().writes(2_u64))
	}
	fn revoke() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(3_u64))
			.saturating_add(RocksDbWeight::get().writes(2_u64))
	}
	fn set_binding_open() -> Weight {
		Weight::from_parts(10_000_000, 0)
			.saturating_add(RocksDbWeight::get().writes(1_u64))
	}
	/// Reads `Bindings`; the authorisation marker is whitelisted. The inner call is added by the caller.
	fn dispatch_as() -> Weight {
		Weight::from_parts(50_000_000, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(1_u64))
	}
	/// Reads the account, `Bindings`, `Epochs` and the genesis hash; hashes the key and the payload; one owner and one ML-DSA verify.
	fn authorize_bound_key(l: u32) -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(Weight::from_parts(PAYLOAD_BYTE_REF_TIME, 0).saturating_mul(l.into()))
			.saturating_add(RocksDbWeight::get().reads(4_u64))
	}
	/// Writes `PqOnly`; the running-dispatch marker is whitelisted.
	fn set_pq_only() -> Weight {
		Weight::from_parts(40_000_000, 0)
			.saturating_add(RocksDbWeight::get().writes(1_u64))
	}
	/// Reads `PqOnly`, and `Bindings` for an account in it.
	fn check_pq_only() -> Weight {
		Weight::from_parts(15_000_000, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(2_u64))
	}
}
