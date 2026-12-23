//! The transaction extension that authorises [`Call::dispatch_as`].

use crate::{Authorized, Bindings, Call, Config, Dispatching, Epochs, Pallet, WeightInfo};
use codec::{Decode, DecodeWithMemTracking, Encode, Output};
use frame_support::{
	dispatch::DispatchInfo, pallet_prelude::TransactionSource, traits::IsSubType, weights::Weight,
	CloneNoBound, EqNoBound, PartialEqNoBound, RuntimeDebugNoBound,
};
use frame_system::RawOrigin;
use scale_info::TypeInfo;
use sp_runtime::{
	traits::{
		AsSystemOriginSigner, AsTransactionAuthorizedOrigin, DispatchInfoOf, Dispatchable, Implication,
		PostDispatchInfoOf, TransactionExtension, ValidateResult, Zero,
	},
	transaction_validity::{InvalidTransaction, TransactionValidityError, ValidTransaction},
	DispatchResult,
};

/// `InvalidTransaction::Custom` code: the account has no bound key.
pub const INVALID_NOT_BOUND: u8 = 110;
/// `InvalidTransaction::Custom` code: the key in the call is not the account's bound key.
pub const INVALID_KEY_MISMATCH: u8 = 111;
/// `InvalidTransaction::Custom` code: the account is `pq_only` and this is a plain signed transaction.
pub const INVALID_PQ_ONLY: u8 = 112;

type CallOf<T> = <T as frame_system::Config>::RuntimeCall;

/// Authorises a general transaction whose call is [`Call::dispatch_as`], refuses the plain signed
/// transactions of a `pq_only` account, and passes every other transaction through untouched.
///
/// It checks the account's own signature and its bound key's over [`Pallet::dispatch_message`], then
/// sets the origin to `Signed(account)`, so the extensions after it treat the transaction as any
/// signed one: `CheckNonce` uses and increments the account's nonce, the fee and tip come from the
/// account, the priority follows the tip. **It must therefore come before every extension that reads
/// the signer or whose data must be signed** (version, genesis, era, nonce, tip, metadata hash).
///
/// Nothing before it may carry data of its own: that data would not be signed by a `dispatch_as`.
/// Nothing after it may set a signer: the pool would accept such a transaction of a `pq_only`
/// account, though a block would still refuse it (`prepare`).
///
/// It encodes to nothing, in the transaction and in the signed payload, so a plain signed
/// transaction keeps the exact bytes it had before.
///
/// The checks run cheapest first, because the pool runs them before anyone has paid: that the
/// account exists, the nonce, the
/// key's hash, then the account's own signature, and ML-DSA only when all of those passed. The
/// account and its nonce come first (one read), so a spent statement is refused before any signature check. It is only a
/// filter: `CheckNonce` alone decides whether the transaction's nonce is the right one.
#[derive(
	Encode,
	Decode,
	DecodeWithMemTracking,
	CloneNoBound,
	EqNoBound,
	PartialEqNoBound,
	RuntimeDebugNoBound,
	TypeInfo,
)]
#[scale_info(skip_type_params(T))]
pub struct AuthorizeBoundKey<T>(core::marker::PhantomData<T>);

impl<T> AuthorizeBoundKey<T> {
	pub fn new() -> Self {
		Self(Default::default())
	}
}

impl<T> Default for AuthorizeBoundKey<T> {
	fn default() -> Self {
		Self::new()
	}
}

impl<T: Config + Send + Sync> TransactionExtension<CallOf<T>> for AuthorizeBoundKey<T>
where
	CallOf<T>: Dispatchable<Info = DispatchInfo> + IsSubType<Call<T>>,
	T::RuntimeOrigin: AsSystemOriginSigner<T::AccountId>,
{
	const IDENTIFIER: &'static str = "AuthorizeBoundKey";
	type Implicit = ();
	/// The account to dispatch as, when this transaction is a `dispatch_as`.
	type Val = Option<T::AccountId>;
	/// Whether an authorisation was recorded.
	type Pre = bool;

	fn weight(&self, call: &CallOf<T>) -> Weight {
		match call.is_sub_type() {
			// The signed payload is the inner call plus the other extensions' data, which is small
			// and fixed; the whole inner call's size stands for both, with room for the rest.
			Some(Call::dispatch_as { call, .. }) => T::WeightInfo::authorize_bound_key(
				(call.encoded_size() as u32).saturating_add(EXTENSION_DATA_LEN),
			),
			_ => T::WeightInfo::check_pq_only(),
		}
	}

	fn validate(
		&self,
		origin: T::RuntimeOrigin,
		call: &CallOf<T>,
		_info: &DispatchInfoOf<CallOf<T>>,
		_len: usize,
		_self_implicit: Self::Implicit,
		inherited_implication: &impl Implication,
		_source: TransactionSource,
	) -> ValidateResult<Self::Val, CallOf<T>> {
		// Signed before it got here means signed the plain way. `prepare` looks again at the end.
		if origin.as_system_origin_signer().is_some_and(Pallet::<T>::is_pq_only) {
			return Err(InvalidTransaction::Custom(INVALID_PQ_ONLY).into());
		}
		let Some(Call::dispatch_as { account, nonce, call, pk, owner_signature, signature }) =
			call.is_sub_type()
		else {
			return Ok((ValidTransaction::default(), None, origin));
		};
		// Already signed the plain way: refused here rather than charged for a call that must fail.
		if origin.is_transaction_authorized() {
			return Err(InvalidTransaction::BadSigner.into());
		}
		// The extension version is not signed, so only the one that exists is accepted.
		let implication = inherited_implication.parts();
		let mut version = FirstByte(None);
		implication.base.encode_to(&mut version);
		if version.0 != Some(EXTENSION_VERSION) {
			return Err(InvalidTransaction::BadProof.into());
		}
		// What `CheckNonce` asks of the account, asked before the signatures: an account that no longer
		// exists cannot pay, and would otherwise be given a full check each time.
		let state = frame_system::Account::<T>::get(account);
		if state.providers.is_zero() && state.sufficients.is_zero() {
			return Err(InvalidTransaction::Payment.into());
		}
		if *nonce < state.nonce {
			return Err(InvalidTransaction::Stale.into());
		}

		let bound =
			Bindings::<T>::get(account).ok_or(InvalidTransaction::Custom(INVALID_NOT_BOUND))?;
		if sp_io::hashing::blake2_256(pk) != bound.pk_hash {
			return Err(InvalidTransaction::Custom(INVALID_KEY_MISMATCH).into());
		}

		// The outer call holds the signatures, so it cannot be signed itself; everything else in
		// the transaction is: the inner call, and the data of every extension after this one.
		let payload_hash =
			(call, &implication.explicit, &implication.implicit).using_encoded(sp_io::hashing::blake2_256);
		let message = Pallet::<T>::dispatch_message(
			account,
			Epochs::<T>::get(account),
			*nonce,
			&bound.pk_hash,
			&payload_hash,
		);
		if !Pallet::<T>::owner_signed(account, &message, owner_signature) ||
			!bound.scheme.verify(pk, &message, signature)
		{
			return Err(InvalidTransaction::BadProof.into());
		}

		Ok((
			ValidTransaction::default(),
			Some(account.clone()),
			RawOrigin::Signed(account.clone()).into(),
		))
	}

	fn prepare(
		self,
		val: Self::Val,
		origin: &T::RuntimeOrigin,
		_call: &CallOf<T>,
		_info: &DispatchInfoOf<CallOf<T>>,
		_len: usize,
	) -> Result<Self::Pre, TransactionValidityError> {
		// This is the origin the call will get, after every extension. An extension added after this
		// one might have set a signer that `validate` never saw; no `pq_only` account gets through
		// that way. (The flag was read in `validate`, so this read is not charged again.)
		if origin
			.as_system_origin_signer()
			.is_some_and(|who| val.as_ref() != Some(who) && Pallet::<T>::is_pq_only(who))
		{
			return Err(InvalidTransaction::Custom(INVALID_PQ_ONLY).into());
		}
		let authorized = val.is_some();
		if let Some(who) = val {
			Authorized::<T>::put(who);
		}
		Ok(authorized)
	}

	fn post_dispatch_details(
		pre: Self::Pre,
		_info: &DispatchInfoOf<CallOf<T>>,
		_post_info: &PostDispatchInfoOf<CallOf<T>>,
		_len: usize,
		_result: &DispatchResult,
	) -> Result<Weight, TransactionValidityError> {
		// `dispatch_as` takes it, but not if it failed (rolled back) or never ran (call filter).
		if pre {
			Authorized::<T>::kill();
			Dispatching::<T>::kill();
		}
		Ok(Weight::zero())
	}
}

/// More than the encoded data of the other extensions, explicit and implicit (about 130 bytes).
const EXTENSION_DATA_LEN: u32 = 256;

/// The only transaction extension version there is.
pub(crate) const EXTENSION_VERSION: u8 = 0;

/// Keeps the first byte written to it: the extension version, which heads the base implication.
struct FirstByte(Option<u8>);

impl Output for FirstByte {
	fn write(&mut self, bytes: &[u8]) {
		if self.0.is_none() {
			self.0 = bytes.first().copied();
		}
	}
}
