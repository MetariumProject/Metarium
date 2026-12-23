//! Benchmarks for pallet-pq-keys. Keys are derived from fixed seeds and statements are signed in
//! the (unmeasured) setup, so each measured call runs its real ML-DSA-87 verifications.
#![cfg(feature = "runtime-benchmarks")]

use super::*;
use crate::Pallet as PqKeys;
use alloc::vec::Vec;
use frame_benchmarking::v2::*;
use alloc::{boxed::Box, vec};
use codec::Encode;
use frame_support::{
	dispatch::{DispatchInfo, GetDispatchInfo},
	pallet_prelude::TransactionSource,
	traits::{EnsureOrigin, IsSubType},
	BoundedVec,
};
use frame_system::{Call as SystemCall, RawOrigin};
use sp_runtime::traits::{
	AsSystemOriginSigner, Dispatchable, TransactionExtension, TxBaseImplication,
};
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

/// A `dispatch_as` of `inner`, whose owner signature is over the `<Bytes>` form (the worst case: the
/// as-is form is tried first). Signed for a pipeline with no other extension.
fn dispatch_as_call<T: Config>(
	who: &T::AccountId,
	sk: &SigningKey<MlDsa87>,
	inner: SystemCall<T>,
) -> Call<T> {
	let inner: Box<<T as Config>::RuntimeCall> = Box::new(inner.into());
	let payload_hash = inner.using_encoded(sp_io::hashing::blake2_256);
	let nonce = frame_system::Pallet::<T>::account_nonce(who);
	let msg =
		PqKeys::<T>::dispatch_message(who, Epochs::<T>::get(who), nonce, &hash(sk), &payload_hash);
	let mut wrapped = b"<Bytes>".to_vec();
	wrapped.extend_from_slice(&msg);
	wrapped.extend_from_slice(b"</Bytes>");
	Call::dispatch_as {
		account: who.clone(),
		nonce,
		call: inner,
		pk: pk(sk),
		owner_signature: T::BenchmarkHelper::sign(who, &wrapped),
		signature: sign(sk, &msg),
	}
}

#[benchmarks(where
	T: Send + Sync,
	<T as frame_system::Config>::RuntimeCall:
		Dispatchable<Info = DispatchInfo> + GetDispatchInfo + IsSubType<Call<T>> + From<Call<T>>,
	T::RuntimeOrigin: AsSystemOriginSigner<T::AccountId>,
)]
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

	/// The call's own overhead: its inner call is an empty `remark`.
	#[benchmark]
	fn dispatch_as() {
		let who = T::BenchmarkHelper::owner();
		let k = key(1);
		bound::<T>(&who, &k);
		let call = dispatch_as_call::<T>(&who, &k, SystemCall::remark { remark: vec![] });
		Authorized::<T>::put(&who);
		#[block]
		{
			use frame_support::traits::UnfilteredDispatchable;
			call.dispatch_bypass_filter(RawOrigin::Signed(who.clone()).into())
				.expect("an authorised dispatch");
		}
		assert!(!Authorized::<T>::exists());
	}

	/// The extension's whole `weight`, `validate` and `prepare`: both signatures, over an `l`-byte payload.
	#[benchmark]
	fn authorize_bound_key(l: Linear<0, { 1024 * 1024 }>) {
		let who = T::BenchmarkHelper::owner();
		let k = key(1);
		bound::<T>(&who, &k);
		// `l` one-byte items: each is encoded and measured on its own, which costs more than one piece
		let inner = SystemCall::kill_storage { keys: vec![vec![]; l as usize] };
		let call: <T as frame_system::Config>::RuntimeCall =
			dispatch_as_call::<T>(&who, &k, inner).into();
		let info = call.get_dispatch_info();
		// the extension refuses an account that does not exist before it checks any signature
		frame_system::Pallet::<T>::inc_providers(&who);
		let ext = AuthorizeBoundKey::<T>::new();
		#[block]
		{
			let _ = ext.weight(&call);
			let (_, val, origin) = ext
				.validate(
					RawOrigin::None.into(),
					&call,
					&info,
					0,
					(),
					&TxBaseImplication((crate::extension::EXTENSION_VERSION, &call)),
					TransactionSource::External,
				)
				.expect("both signatures are good");
			ext.prepare(val, &origin, &call, &info, 0).expect("prepared");
		}
		assert_eq!(Authorized::<T>::get(), Some(who));
	}

	#[benchmark]
	fn set_pq_only() {
		let who = T::BenchmarkHelper::owner();
		bound::<T>(&who, &key(1));
		Dispatching::<T>::put(&who);
		#[extrinsic_call]
		_(RawOrigin::Signed(who.clone()), true);
		assert!(PqKeys::<T>::is_pq_only(&who));
	}

	/// What every other transaction pays: `validate` and `prepare` each look at its signer. The worst
	/// case that passes is a flag with no key bound, where each looks twice.
	#[benchmark]
	fn check_pq_only() {
		let who = T::BenchmarkHelper::owner();
		PqOnly::<T>::insert(&who, ());
		let call: <T as frame_system::Config>::RuntimeCall =
			SystemCall::<T>::remark { remark: vec![] }.into();
		let info = call.get_dispatch_info();
		let ext = AuthorizeBoundKey::<T>::new();
		#[block]
		{
			let (_, val, origin) = ext
				.validate(
					RawOrigin::Signed(who).into(),
					&call,
					&info,
					0,
					(),
					&TxBaseImplication(()),
					TransactionSource::External,
				)
				.expect("not pq_only");
			ext.prepare(val, &origin, &call, &info, 0).expect("prepared");
		}
	}

	impl_benchmark_test_suite!(PqKeys, crate::mock::new_test_ext(), crate::mock::Test);
}
