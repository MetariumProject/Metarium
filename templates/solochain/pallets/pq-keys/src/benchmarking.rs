//! Benchmarks for pallet-pq-keys. Keys are derived from fixed seeds and statements are signed in
//! the (unmeasured) setup, so each measured call runs its real ML-DSA-87 verifications.
#![cfg(feature = "runtime-benchmarks")]

use super::*;
use crate::{BenchmarkHelper as _, Pallet as PqKeys};
use alloc::vec::Vec;
use frame_benchmarking::v2::*;
use frame_support::{traits::EnsureOrigin, BoundedVec};
use frame_system::RawOrigin;
use ml_dsa::{Keypair as _, MlDsa87, Seed, SigningKey};

fn key(n: u8) -> SigningKey<MlDsa87> {
	SigningKey::<MlDsa87>::from_seed(&Seed::from([n; 32]))
}

fn pk_vec(sk: &SigningKey<MlDsa87>) -> Vec<u8> {
	sk.verifying_key().encode().as_slice().to_vec()
}

fn pk(sk: &SigningKey<MlDsa87>) -> PublicKeyOf {
	BoundedVec::try_from(pk_vec(sk)).expect("an ML-DSA-87 key fits")
}

fn sign(sk: &SigningKey<MlDsa87>, msg: &[u8]) -> SignatureOf {
	let sig = sk.expanded_key().sign_deterministic(msg, CONTEXT).expect("a short context");
	BoundedVec::try_from(sig.encode().as_slice().to_vec()).expect("an ML-DSA-87 signature fits")
}

fn hash(sk: &SigningKey<MlDsa87>) -> [u8; 32] {
	sp_io::hashing::blake2_256(&pk_vec(sk))
}

fn bound<T: Config>(who: &T::AccountId, sk: &SigningKey<MlDsa87>) {
	let epoch = Epochs::<T>::get(who);
	let msg = PqKeys::<T>::bind_message(who, PqScheme::MlDsa87, epoch, &hash(sk));
	let owner = T::BenchmarkHelper::sign(who, &msg);
	PqKeys::<T>::bind(RawOrigin::Signed(who.clone()).into(), PqScheme::MlDsa87, pk(sk), sign(sk, &msg), owner)
		.expect("setup bind");
}

#[benchmarks]
mod benchmarks {
	use super::*;

	#[benchmark]
	fn bind() {
		let who = T::BenchmarkHelper::owner();
		let k = key(1);
		let msg = PqKeys::<T>::bind_message(&who, PqScheme::MlDsa87, 0, &hash(&k));
		let proof = sign(&k, &msg);
		// The as-is form fails and the <Bytes> form passes: the worst case, two owner verifies.
		let mut wrapped = b"<Bytes>".to_vec();
		wrapped.extend_from_slice(&msg);
		wrapped.extend_from_slice(b"</Bytes>");
		let owner = T::BenchmarkHelper::sign(&who, &wrapped);
		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), PqScheme::MlDsa87, pk(&k), proof, owner);
		assert!(Bindings::<T>::contains_key(&who));
	}

	#[benchmark]
	fn rotate() {
		let who = T::BenchmarkHelper::owner();
		let (k1, k2) = (key(1), key(2));
		bound::<T>(&who, &k1);
		let epoch = Epochs::<T>::get(&who);
		let old_sig = sign(
			&k1,
			&PqKeys::<T>::rotate_message(&who, epoch, &hash(&k1), PqScheme::MlDsa87, &hash(&k2)),
		);
		let new_proof =
			sign(&k2, &PqKeys::<T>::bind_message(&who, PqScheme::MlDsa87, epoch, &hash(&k2)));
		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), pk(&k1), old_sig, PqScheme::MlDsa87, pk(&k2), new_proof);
		assert_eq!(Bindings::<T>::get(&who).map(|b| b.pk_hash), Some(hash(&k2)));
	}

	#[benchmark]
	fn revoke() {
		let who = T::BenchmarkHelper::owner();
		let k = key(1);
		bound::<T>(&who, &k);
		let epoch = Epochs::<T>::get(&who);
		let sig = sign(&k, &PqKeys::<T>::revoke_message(&who, epoch, &hash(&k)));
		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), pk(&k), sig);
		assert!(!Bindings::<T>::contains_key(&who));
	}

	#[benchmark]
	fn set_binding_open() -> Result<(), BenchmarkError> {
		let origin =
			T::AdminOrigin::try_successful_origin().map_err(|_| BenchmarkError::Weightless)?;
		#[extrinsic_call]
		_(origin as T::RuntimeOrigin, false);
		assert!(!BindingOpen::<T>::get());
		Ok(())
	}

	impl_benchmark_test_suite!(PqKeys, crate::mock::new_test_ext(), crate::mock::Test);
}
