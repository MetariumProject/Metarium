//! Weights for `pallet_pq_keys`.
//!
//! Set by hand from measurements, and never below them. Measured on 2026-12-23 with
//!
//! ```text
//! frame-omni-bencher v1 benchmark pallet --runtime <solochain runtime wasm> \
//!     --pallet pallet_pq_keys --extrinsic '*' --steps 50 --repeat 20
//! ```
//!
//! on six 4-vCPU cloud machines of one type (Intel Xeon, 2.2 GHz), two runs on each; the four calls
//! that verify nothing ran five more times with 200 repeats. `check_pq_only` and the payload bytes were
//! measured on three of the six. Machines of the same type differed by
//! about 30%. Each time here is at least the slowest run's result plus 50%. Those results are in
//! `MEASURED` below, and a test holds the weights to that margin. Do not paste the bencher's output
//! over this file: it has no margin.

#![cfg_attr(rustfmt, rustfmt_skip)]
#![allow(unused_parens)]
#![allow(unused_imports)]
#![allow(missing_docs)]

use frame_support::{traits::Get, weights::{constants::RocksDbWeight, Weight}};
use core::marker::PhantomData;

/// Ref time budgeted for one ML-DSA-87 verification in Wasm (5.2 ms).
pub const MLDSA87_VERIFY_REF_TIME: u64 = 5_200_000_000;
/// Ref time budgeted for checking the account's own signature on `bind`: up to two
/// sr25519/ed25519/ecdsa verifications (as is, and `<Bytes>`-wrapped), 0.5 ms.
pub const OWNER_VERIFY_REF_TIME: u64 = 500_000_000;
/// Ref time budgeted per byte of a `dispatch_as` payload: encoded, measured and hashed (33 ns: the
/// worst case is a payload of many one-byte items).
pub const PAYLOAD_BYTE_REF_TIME: u64 = 33_000;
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
	/// Reads `BindingOpen`, `Bindings`, `Epochs` and the genesis hash; writes those two and `PqOnly`; one ML-DSA and one owner verify.
	fn bind() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(4_u64))
			.saturating_add(T::DbWeight::get().writes(3_u64))
	}
	/// Reads `Bindings`, `Epochs` and the genesis hash; writes `Bindings`, `Epochs`; two verifies.
	fn rotate() -> Weight {
		Weight::from_parts(2 * MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(3_u64))
			.saturating_add(T::DbWeight::get().writes(2_u64))
	}
	/// Reads `Bindings`, `Epochs`, `PqOnly` and the genesis hash; writes `Bindings`, `Epochs`; one verify.
	fn revoke() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(4_u64))
			.saturating_add(T::DbWeight::get().writes(2_u64))
	}
	/// Writes `BindingOpen`.
	fn set_binding_open() -> Weight {
		Weight::from_parts(22_000_000, 0)
			.saturating_add(T::DbWeight::get().writes(1_u64))
	}
	/// Reads `Bindings`; the authorisation marker is whitelisted. The inner call is added by the caller.
	fn dispatch_as() -> Weight {
		Weight::from_parts(85_000_000, BINDING_PROOF_SIZE)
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
		Weight::from_parts(50_000_000, 0)
			.saturating_add(T::DbWeight::get().writes(1_u64))
	}
	/// Reads `PqOnly`, and `Bindings` for an account in it; `validate` and `prepare` both look.
	fn check_pq_only() -> Weight {
		Weight::from_parts(36_000_000, BINDING_PROOF_SIZE)
			.saturating_add(T::DbWeight::get().reads(2_u64))
	}
}

// For tests and for runtimes without benchmarks.
impl WeightInfo for () {
	fn bind() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME + OWNER_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(4_u64))
			.saturating_add(RocksDbWeight::get().writes(3_u64))
	}
	fn rotate() -> Weight {
		Weight::from_parts(2 * MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(3_u64))
			.saturating_add(RocksDbWeight::get().writes(2_u64))
	}
	fn revoke() -> Weight {
		Weight::from_parts(MLDSA87_VERIFY_REF_TIME, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(4_u64))
			.saturating_add(RocksDbWeight::get().writes(2_u64))
	}
	fn set_binding_open() -> Weight {
		Weight::from_parts(22_000_000, 0)
			.saturating_add(RocksDbWeight::get().writes(1_u64))
	}
	/// Reads `Bindings`; the authorisation marker is whitelisted. The inner call is added by the caller.
	fn dispatch_as() -> Weight {
		Weight::from_parts(85_000_000, BINDING_PROOF_SIZE)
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
		Weight::from_parts(50_000_000, 0)
			.saturating_add(RocksDbWeight::get().writes(1_u64))
	}
	/// Reads `PqOnly`, and `Bindings` for an account in it; `validate` and `prepare` both look.
	fn check_pq_only() -> Weight {
		Weight::from_parts(36_000_000, BINDING_PROOF_SIZE)
			.saturating_add(RocksDbWeight::get().reads(2_u64))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use frame_support::weights::constants::RocksDbWeight;

	/// The weights a runtime uses. The mock prices a read at 1 and a write at 100, so they can be counted.
	type Used = SubstrateWeight<crate::mock::Test>;

	/// The slowest run's result over all machines, in picoseconds, without database reads and writes;
	/// then the storage reads and writes the bencher counted.
	const MEASURED: [(&str, fn() -> Weight, fn() -> Weight, u64, u64, u64); 8] = [
		("bind", Used::bind, <()>::bind, 3_025_458_000, 4, 3),
		("rotate", Used::rotate, <()>::rotate, 5_766_034_000, 3, 2),
		("revoke", Used::revoke, <()>::revoke, 3_338_905_000, 4, 2),
		("set_binding_open", Used::set_binding_open, <()>::set_binding_open, 14_339_000, 0, 1),
		("dispatch_as", Used::dispatch_as, <()>::dispatch_as, 55_254_000, 1, 0),
		(
			"authorize_bound_key",
			|| Used::authorize_bound_key(0),
			|| <()>::authorize_bound_key(0),
			2_999_409_000,
			4,
			0,
		),
		("set_pq_only", Used::set_pq_only, <()>::set_pq_only, 31_046_000, 0, 1),
		("check_pq_only", Used::check_pq_only, <()>::check_pq_only, 23_605_000, 2, 0),
	];
	const MEASURED_PAYLOAD_BYTE: u64 = 21_460;
	/// The largest proof the bencher estimated, for a call that reads a binding.
	const MEASURED_PROOF: u64 = 3_593;

	#[test]
	fn weights_are_the_slowest_measurement_plus_half() {
		for (name, used, default, time, reads, writes) in MEASURED {
			let (time_used, db) = (used().ref_time() / 1_000 * 1_000, used().ref_time() % 1_000);
			assert_eq!(db, reads + 100 * writes, "{name}: database reads and writes");
			assert!(time_used >= time * 3 / 2, "{name}: {time_used} is too low");
			let same = Weight::from_parts(time_used, used().proof_size())
				.saturating_add(RocksDbWeight::get().reads_writes(reads, writes));
			assert_eq!(same, default(), "{name}: the two sets of weights differ");
			assert!(reads == 0 || used().proof_size() >= MEASURED_PROOF, "{name}: proof size");
		}
	}

	#[test]
	fn every_payload_byte_is_charged() {
		const L: u32 = 1024 * 1024;
		for weight in [Used::authorize_bound_key, <()>::authorize_bound_key] {
			let bytes = weight(L).ref_time() - weight(0).ref_time();
			assert!(bytes >= L as u64 * MEASURED_PAYLOAD_BYTE * 3 / 2, "{bytes} is too low");
		}
	}
}
