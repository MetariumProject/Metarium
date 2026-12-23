//! `PqKeys::dispatch_as` through the runtime's real transaction pipeline: validated as the pool
//! does, and applied as a block does.

use crate::{configs::RuntimeBlockWeights, *};
use codec::Encode;
use frame_support::{
	assert_ok,
	storage::{with_transaction, TransactionOutcome},
};
use ml_dsa::{Keypair as _, MlDsa87, Seed, SigningKey};
use pallet_pq_keys::{Authorized, Bindings, Epochs, PqScheme, CONTEXT};
use sp_core::{sr25519, Pair, H256};
use sp_keyring::Sr25519Keyring::{Alice, Bob, Charlie};
use sp_runtime::{
	generic::{Era, Preamble},
	traits::{Header as _, TransactionExtension},
	transaction_validity::{
		InvalidTransaction, TransactionSource, TransactionValidity, TransactionValidityError,
	},
	DispatchError,
};

type PqKey = SigningKey<MlDsa87>;
type PqCall = pallet_pq_keys::Call<Runtime>;

const GENESIS: H256 = H256::repeat_byte(0x4d);

fn new_test_ext() -> sp_io::TestExternalities {
	let mut storage = frame_system::GenesisConfig::<Runtime>::default().build_storage().unwrap();
	pallet_balances::GenesisConfig::<Runtime> {
		balances: [Alice, Bob].iter().map(|k| (k.to_account_id(), 100 * UNIT)).collect(),
		..Default::default()
	}
	.assimilate_storage(&mut storage)
	.unwrap();
	pallet_sudo::GenesisConfig::<Runtime> { key: Some(Alice.to_account_id()) }
		.assimilate_storage(&mut storage)
		.unwrap();
	let mut ext = sp_io::TestExternalities::new(storage);
	ext.execute_with(|| {
		Executive::initialize_block(&Header::new(
			1,
			Default::default(),
			Default::default(),
			GENESIS,
			Default::default(),
		));
		frame_system::Pallet::<Runtime>::reset_events();
	});
	ext
}

fn key(n: u8) -> PqKey {
	PqKey::from_seed(&Seed::from([n; 32]))
}
fn pk(k: &PqKey) -> Vec<u8> {
	k.verifying_key().encode().as_slice().to_vec()
}
fn pk_hash(k: &PqKey) -> [u8; 32] {
	sp_io::hashing::blake2_256(&pk(k))
}
fn pq_sign(k: &PqKey, message: &[u8]) -> Vec<u8> {
	k.expanded_key().sign_deterministic(message, CONTEXT).unwrap().encode().as_slice().to_vec()
}

fn bind(who: &sr25519::Pair, k: &PqKey) {
	let account = AccountId::from(who.public());
	let message = PqKeys::bind_message(
		&account,
		PqScheme::MlDsa87,
		Epochs::<Runtime>::get(&account),
		&pk_hash(k),
	);
	assert_ok!(PqKeys::bind(
		RuntimeOrigin::signed(account),
		PqScheme::MlDsa87,
		pk(k).try_into().unwrap(),
		pq_sign(k, &message).try_into().unwrap(),
		who.sign(&message).into(),
	));
}

fn extension(nonce: Nonce, tip: Balance) -> TxExtension {
	(
		frame_system::AuthorizeCall::new(),
		pallet_pq_keys::AuthorizeBoundKey::new(),
		frame_system::CheckNonZeroSender::new(),
		frame_system::CheckSpecVersion::new(),
		frame_system::CheckTxVersion::new(),
		frame_system::CheckGenesis::new(),
		frame_system::CheckEra::from(Era::Immortal),
		frame_system::CheckNonce::from(nonce),
		frame_system::CheckWeight::new(),
		pallet_transaction_payment::ChargeTransactionPayment::from(tip),
		frame_metadata_hash_extension::CheckMetadataHash::new(false),
		frame_system::WeightReclaim::new(),
	)
}

/// What a client signs for `call`, written out by hand: the bytes a plain signed transaction signs.
fn plain_payload(call: &RuntimeCall, nonce: Nonce, tip: Balance) -> Vec<u8> {
	let mut out = call.encode();
	out.push(0); // immortal era
	codec::Compact(nonce).encode_to(&mut out);
	codec::Compact(tip).encode_to(&mut out);
	out.push(0); // metadata hash: disabled
	out.extend_from_slice(&VERSION.spec_version.to_le_bytes());
	out.extend_from_slice(&VERSION.transaction_version.to_le_bytes());
	out.extend_from_slice(GENESIS.as_bytes()); // genesis
	out.extend_from_slice(GENESIS.as_bytes()); // era block: genesis, for an immortal era
	out.push(0); // no metadata hash
	out
}

fn plain(who: &sr25519::Pair, call: RuntimeCall, nonce: Nonce) -> UncheckedExtrinsic {
	let payload = plain_payload(&call, nonce, 0);
	let signature = if payload.len() > 256 {
		who.sign(&sp_io::hashing::blake2_256(&payload))
	} else {
		who.sign(&payload)
	};
	UncheckedExtrinsic::new_signed(
		call,
		AccountId::from(who.public()).into(),
		signature.into(),
		extension(nonce, 0),
	)
}

/// The parts of a `dispatch_as`, so a test can break one at a time.
#[derive(Clone)]
struct Hybrid {
	account: AccountId,
	call: RuntimeCall,
	nonce: Nonce,
	tip: Balance,
	pk: Vec<u8>,
	owner_signature: Signature,
	signature: Vec<u8>,
}

impl Hybrid {
	fn new(who: &sr25519::Pair, k: &PqKey, call: RuntimeCall, nonce: Nonce, tip: Balance) -> Self {
		let account = AccountId::from(who.public());
		let message = PqKeys::dispatch_message(
			&account,
			Epochs::<Runtime>::get(&account),
			nonce,
			&pk_hash(k),
			&sp_io::hashing::blake2_256(&plain_payload(&call, nonce, tip)),
		);
		Self {
			account,
			call,
			nonce,
			tip,
			pk: pk(k),
			owner_signature: who.sign(&message).into(),
			signature: pq_sign(k, &message),
		}
	}

	fn as_call(self) -> RuntimeCall {
		PqCall::dispatch_as {
			account: self.account,
			nonce: self.nonce,
			call: Box::new(self.call),
			pk: self.pk.try_into().unwrap(),
			owner_signature: self.owner_signature,
			signature: self.signature.try_into().unwrap(),
		}
		.into()
	}

	fn tx(self) -> UncheckedExtrinsic {
		let extension = extension(self.nonce, self.tip);
		UncheckedExtrinsic::new_transaction(self.as_call(), extension)
	}
}

/// Runs `f` and rolls its changes back: the pool and the block builder both discard the state of a
/// transaction they only checked, or refused.
fn discarded<R>(f: impl FnOnce() -> R) -> R {
	with_transaction(|| TransactionOutcome::Rollback(Ok::<_, DispatchError>(f()))).unwrap()
}

fn validate(tx: UncheckedExtrinsic) -> TransactionValidity {
	discarded(|| Executive::validate_transaction(TransactionSource::External, tx, GENESIS))
}

fn invalid(tx: UncheckedExtrinsic) -> InvalidTransaction {
	let in_pool = validate(tx.clone()).expect_err("the pool must refuse it");
	let in_block =
		discarded(|| Executive::apply_extrinsic(tx)).expect_err("a block must refuse it");
	assert_eq!(in_pool, in_block);
	match in_pool {
		TransactionValidityError::Invalid(e) => e,
		other => panic!("unexpected: {other:?}"),
	}
}

fn apply(tx: UncheckedExtrinsic) -> Result<(), DispatchError> {
	assert_ok!(validate(tx.clone()));
	let result = Executive::apply_extrinsic(tx).expect("valid");
	assert!(!Authorized::<Runtime>::exists(), "never outlives its transaction");
	assert!(!pallet_pq_keys::Dispatching::<Runtime>::exists(), "nor does this");
	result
}

fn remark(n: u8) -> RuntimeCall {
	SystemCall::remark_with_event { remark: vec![n] }.into()
}
fn send(value: Balance) -> RuntimeCall {
	BalancesCall::transfer_keep_alive { dest: Charlie.to_account_id().into(), value }.into()
}
fn nonce(who: &AccountId) -> Nonce {
	System::account_nonce(who)
}
fn free(who: &AccountId) -> Balance {
	Balances::free_balance(who)
}
fn not_authorized() -> DispatchError {
	pallet_pq_keys::Error::<Runtime>::NotAuthorized.into()
}

// ---- plain signed transactions do not change ----

#[test]
fn a_plain_signed_transaction_keeps_its_bytes() {
	new_test_ext().execute_with(|| {
		// extra: era, nonce, tip, metadata mode. The new extension adds nothing to it, nor to
		// what is signed.
		let ext = extension(5, 7);
		assert_eq!(ext.encode(), vec![0, 5 << 2, 7 << 2, 0]);
		let call = remark(1);
		let signed = (&call, &ext, ext.implicit().unwrap()).encode();
		assert_eq!(signed, plain_payload(&call, 5, 7));
		assert_eq!(VERSION.transaction_version, 1);
	});
}

#[test]
fn plain_signing_still_works_bound_or_not() {
	new_test_ext().execute_with(|| {
		assert_ok!(apply(plain(&Alice.pair(), send(UNIT), 0)));
		bind(&Alice.pair(), &key(1));
		assert_ok!(apply(plain(&Alice.pair(), send(UNIT), 1)));
		assert_ok!(apply(plain(&Bob.pair(), send(UNIT), 0)));
		assert_eq!(free(&Charlie.to_account_id()), 3 * UNIT);
	});
}

// ---- dispatch_as ----

#[test]
fn a_bound_account_dispatches_with_its_usual_nonce_and_fee() {
	new_test_ext().execute_with(|| {
		let (alice, k) = (Alice.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		let epoch = Epochs::<Runtime>::get(&alice);
		let before = free(&alice);

		let tx = Hybrid::new(&Alice.pair(), &k, send(UNIT), 0, 0).tx();
		let quoted =
			TransactionPayment::query_info(tx.clone(), tx.encoded_size() as u32).partial_fee;
		assert_ok!(apply(tx));

		assert_eq!(free(&Charlie.to_account_id()), UNIT);
		assert_eq!(nonce(&alice), 1);
		let fee = before - UNIT - free(&alice);
		assert!(fee > 0 && fee <= quoted, "fee {fee}, quoted {quoted}");
		// it pays for the ML-DSA check
		assert!(fee >= pallet_pq_keys::weights::MLDSA87_VERIFY_REF_TIME as Balance);
		assert_eq!(Epochs::<Runtime>::get(&alice), epoch, "a dispatch does not move the epoch");
		assert!(System::events().iter().any(|e| e.event ==
			pallet_pq_keys::Event::DispatchedAs { who: alice.clone(), pk_hash: pk_hash(&k) }
				.into()));
		// both kinds of transaction share one nonce sequence
		assert_ok!(apply(plain(&Alice.pair(), remark(1), 1)));
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, remark(2), 2, 0).tx()));
	});
}

#[test]
fn a_replay_is_refused() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let tx = Hybrid::new(&Alice.pair(), &k, send(UNIT), 0, 0).tx();
		assert_ok!(apply(tx.clone()));
		assert_eq!(invalid(tx), InvalidTransaction::Stale);
		assert_eq!(free(&Charlie.to_account_id()), UNIT);
	});
}

#[test]
fn a_spent_statement_is_refused_before_its_signatures_are_checked() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let mut spent = Hybrid::new(&Alice.pair(), &k, remark(1), 0, 0);
		assert_ok!(apply(spent.clone().tx()));
		// `Stale`, not `BadProof`: neither signature was looked at
		spent.signature[0] ^= 1;
		assert_eq!(invalid(spent.clone().tx()), InvalidTransaction::Stale);
		spent.owner_signature = Bob.pair().sign(b"").into();
		assert_eq!(invalid(spent.tx()), InvalidTransaction::Stale);
	});
}

#[test]
fn an_emptied_account_is_refused_before_its_signatures_are_checked() {
	new_test_ext().execute_with(|| {
		let (bob, k) = (Bob.to_account_id(), key(1));
		bind(&Bob.pair(), &k);
		assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), bob.clone().into(), 0));
		// removed, and its binding stays
		assert!(!System::account_exists(&bob) && Bindings::<Runtime>::contains_key(&bob));
		let mut tx = Hybrid::new(&Bob.pair(), &k, remark(1), 0, 0);
		assert_eq!(invalid(tx.clone().tx()), InvalidTransaction::Payment);
		// `Payment`, not `BadProof`: neither signature was looked at
		tx.signature[0] ^= 1;
		assert_eq!(invalid(tx.clone().tx()), InvalidTransaction::Payment);
		// funded again, it works again
		assert_ok!(Balances::force_set_balance(RuntimeOrigin::root(), bob.into(), UNIT));
		assert_ok!(apply(Hybrid::new(&Bob.pair(), &k, remark(1), 0, 0).tx()));
	});
}

#[test]
fn a_transaction_refused_in_prepare_leaves_no_authorisation() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let early = |in_call, in_extension| {
			let message = PqKeys::dispatch_message(
				&Alice.to_account_id(),
				1,
				in_call,
				&pk_hash(&k),
				&sp_io::hashing::blake2_256(&plain_payload(&remark(1), in_extension, 0)),
			);
			let mut tx = Hybrid::new(&Alice.pair(), &k, remark(1), in_call, 0);
			tx.owner_signature = Alice.pair().sign(&message).into();
			tx.signature = pq_sign(&k, &message);
			UncheckedExtrinsic::new_transaction(tx.as_call(), extension(in_extension, 0))
		};
		// `CheckNonce` refuses a future nonce after the authorisation was recorded
		for (in_call, in_extension) in [(1, 1), (0, 1)] {
			let result = discarded(|| Executive::apply_extrinsic(early(in_call, in_extension)));
			assert_eq!(result, Err(InvalidTransaction::Future.into()));
			assert!(!Authorized::<Runtime>::exists());
		}
		// the call's nonce does not decide: a wrong one there is included, and pays, all the same
		let before = free(&Alice.to_account_id());
		assert_ok!(apply(early(9, 0)));
		assert!(free(&Alice.to_account_id()) < before);
		assert_eq!(invalid(early(9, 0)), InvalidTransaction::Stale);
	});
}

#[test]
fn a_wallet_wrapped_owner_signature_is_accepted() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let mut tx = Hybrid::new(&Alice.pair(), &k, remark(1), 0, 0);
		let message = PqKeys::dispatch_message(
			&tx.account,
			1,
			0,
			&pk_hash(&k),
			&sp_io::hashing::blake2_256(&plain_payload(&tx.call, 0, 0)),
		);
		let wrapped = [b"<Bytes>", &message[..], b"</Bytes>"].concat();
		tx.owner_signature = Alice.pair().sign(&wrapped).into();
		assert_ok!(apply(tx.tx()));
	});
}

#[test]
fn the_transaction_has_the_documented_bytes() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let tx = Hybrid::new(&Alice.pair(), &k, remark(1), 3, 5);
		let mut body = vec![0x45, 0x00]; // general, format 5; extension version 0
		body.extend_from_slice(&[0, 3 << 2, 5 << 2, 0]); // era, nonce, tip, metadata mode
		body.extend_from_slice(&[13, 4]); // PqKeys::dispatch_as
		body.extend_from_slice(tx.account.as_ref());
		body.extend_from_slice(&3u32.to_le_bytes());
		tx.call.encode_to(&mut body);
		tx.pk.encode_to(&mut body);
		tx.owner_signature.encode_to(&mut body);
		tx.signature.encode_to(&mut body);
		assert_eq!(tx.tx().encode(), body.encode());
	});
}

#[test]
fn a_failed_call_still_costs_the_nonce_and_the_fee_and_cannot_be_replayed() {
	new_test_ext().execute_with(|| {
		let (alice, k) = (Alice.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		let before = free(&alice);
		let tx = Hybrid::new(&Alice.pair(), &k, send(1_000 * UNIT), 0, 0).tx();
		// the inner call's own error, as if it had been sent directly
		assert!(apply(tx.clone()).is_err());
		assert_eq!(nonce(&alice), 1);
		assert!(free(&alice) < before);
		assert_eq!(invalid(tx), InvalidTransaction::Stale);
	});
}

#[test]
fn it_queues_and_competes_in_the_pool_like_a_plain_transaction() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		let hybrid = |nonce, tip| Hybrid::new(&Alice.pair(), &k, remark(1), nonce, tip).tx();
		let now = validate(hybrid(0, 0)).unwrap();
		let same = validate(plain(&Alice.pair(), remark(9), 0)).unwrap();
		// one tag per account and nonce, so only one of the two can be included
		assert_eq!(now.provides, same.provides);
		assert!(now.requires.is_empty());
		assert_eq!(validate(hybrid(1, 0)).unwrap().requires, now.provides);
		assert!(validate(hybrid(0, UNIT)).unwrap().priority > now.priority);
	});
}

#[test]
fn every_signed_part_is_covered_by_both_signatures() {
	new_test_ext().execute_with(|| {
		let (k, other) = (key(1), key(2));
		bind(&Alice.pair(), &k);
		bind(&Bob.pair(), &other);
		let good = Hybrid::new(&Alice.pair(), &k, send(UNIT), 0, 0);
		assert_ok!(validate(good.clone().tx()));

		let bad = |change: &dyn Fn(&mut Hybrid)| {
			let mut tx = good.clone();
			change(&mut tx);
			invalid(tx.tx())
		};
		use InvalidTransaction::{BadProof, Custom};
		assert_eq!(bad(&|t| t.call = send(2 * UNIT)), BadProof);
		assert_eq!(bad(&|t| t.nonce = 1), BadProof);
		// each of the nonce's two places on its own
		let split = |in_call, in_extension| {
			let mut tx = good.clone();
			tx.nonce = in_call;
			UncheckedExtrinsic::new_transaction(tx.as_call(), extension(in_extension, 0))
		};
		assert_eq!(invalid(split(1, 0)), BadProof);
		assert_eq!(invalid(split(0, 1)), BadProof);
		// the data of the other extensions: era, metadata mode
		let with = |change: &dyn Fn(&mut TxExtension)| {
			let mut ext = extension(0, 0);
			change(&mut ext);
			UncheckedExtrinsic::new_transaction(good.clone().as_call(), ext)
		};
		assert_eq!(
			invalid(with(&|e| e.6 = frame_system::CheckEra::from(Era::mortal(64, 0)))),
			BadProof
		);
		assert!(validate(with(&|e| {
			e.10 = frame_metadata_hash_extension::CheckMetadataHash::new(true)
		}))
		.is_err());
		// the extension version, which is not signed: only 0 is accepted
		let version_7 = UncheckedExtrinsic::from_parts(
			good.clone().as_call(),
			Preamble::General(7, extension(0, 0)),
		);
		assert_eq!(invalid(version_7), BadProof);
		// what the chain itself supplies: the same bytes under another version or genesis
		let signed_over = |payload: Vec<u8>| {
			let message = PqKeys::dispatch_message(
				&good.account,
				Epochs::<Runtime>::get(&good.account),
				0,
				&pk_hash(&k),
				&sp_io::hashing::blake2_256(&payload),
			);
			let mut tx = good.clone();
			tx.owner_signature = Alice.pair().sign(&message).into();
			tx.signature = pq_sign(&k, &message);
			tx.tx()
		};
		let payload = plain_payload(&good.call, 0, 0);
		assert_ok!(validate(signed_over(payload.clone())));
		let tail = payload.len() - 1 - 32 - 32 - 4 - 4;
		for (part, at) in [("spec", 0), ("tx version", 4), ("genesis", 8), ("era block", 40)] {
			let mut other = payload.clone();
			other[tail + at] ^= 1;
			assert_eq!(invalid(signed_over(other)), BadProof, "{part}");
		}
		assert_eq!(bad(&|t| t.tip = 1), BadProof);
		// one good signature is not enough, whichever it is
		let by_bob = Hybrid::new(&Bob.pair(), &other, send(UNIT), 0, 0);
		assert_eq!(bad(&|t| t.owner_signature = by_bob.owner_signature.clone()), BadProof);
		assert_eq!(bad(&|t| t.signature = by_bob.signature.clone()), BadProof);
		assert_eq!(bad(&|t| t.signature = vec![]), BadProof);
		// the right statement signed by the wrong ML-DSA key
		let wrong_key = {
			let message = PqKeys::dispatch_message(
				&good.account,
				Epochs::<Runtime>::get(&good.account),
				0,
				&pk_hash(&k),
				&sp_io::hashing::blake2_256(&plain_payload(&good.call, 0, 0)),
			);
			pq_sign(&other, &message)
		};
		assert_eq!(bad(&|t| t.signature = wrong_key.clone()), BadProof);
		// a key that is not the bound one, and an account with none
		assert_eq!(
			bad(&|t| t.pk = by_bob.pk.clone()),
			Custom(pallet_pq_keys::INVALID_KEY_MISMATCH)
		);
		assert_eq!(bad(&|t| t.pk = vec![]), Custom(pallet_pq_keys::INVALID_KEY_MISMATCH));
		// Charlie does not exist yet, then does
		assert_eq!(bad(&|t| t.account = Charlie.to_account_id()), InvalidTransaction::Payment);
		assert_ok!(Balances::force_set_balance(
			RuntimeOrigin::root(),
			Charlie.to_account_id().into(),
			UNIT
		));
		assert_eq!(
			bad(&|t| t.account = Charlie.to_account_id()),
			Custom(pallet_pq_keys::INVALID_NOT_BOUND)
		);
		// nothing above touched the account
		assert_eq!(nonce(&good.account), 0);
		assert_ok!(apply(good.tx()));
	});
}

#[test]
fn a_statement_dies_with_the_key_that_signed_it() {
	new_test_ext().execute_with(|| {
		let (alice, k1, k2) = (Alice.to_account_id(), key(1), key(2));
		bind(&Alice.pair(), &k1);
		let old = Hybrid::new(&Alice.pair(), &k1, remark(1), 0, 0).tx();
		assert_ok!(validate(old.clone()));

		// revoke, then bind the very same key: same hash, later epoch
		let revoke = PqKeys::revoke_message(&alice, 1, &pk_hash(&k1));
		assert_ok!(PqKeys::revoke(
			RuntimeOrigin::signed(alice.clone()),
			pk(&k1).try_into().unwrap(),
			pq_sign(&k1, &revoke).try_into().unwrap()
		));
		assert_eq!(
			invalid(old.clone()),
			InvalidTransaction::Custom(pallet_pq_keys::INVALID_NOT_BOUND)
		);
		bind(&Alice.pair(), &k1);
		assert_eq!(invalid(old), InvalidTransaction::BadProof);

		// a rotation sent through the bound key works, and hands over
		let epoch = Epochs::<Runtime>::get(&alice);
		let rotate = PqCall::rotate {
			old_pk: pk(&k1).try_into().unwrap(),
			old_signature: pq_sign(
				&k1,
				&PqKeys::rotate_message(&alice, epoch, &pk_hash(&k1), PqScheme::MlDsa87, &pk_hash(&k2)),
			)
			.try_into()
			.unwrap(),
			new_scheme: PqScheme::MlDsa87,
			new_pk: pk(&k2).try_into().unwrap(),
			new_proof: pq_sign(
				&k2,
				&PqKeys::bind_message(&alice, PqScheme::MlDsa87, epoch, &pk_hash(&k2)),
			)
			.try_into()
			.unwrap(),
		};
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k1, rotate.into(), 0, 0).tx()));
		assert_eq!(Bindings::<Runtime>::get(&alice).unwrap().pk_hash, pk_hash(&k2));
		assert_eq!(
			invalid(Hybrid::new(&Alice.pair(), &k1, remark(1), 1, 0).tx()),
			InvalidTransaction::Custom(pallet_pq_keys::INVALID_KEY_MISMATCH)
		);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k2, remark(1), 1, 0).tx()));
	});
}

#[test]
fn only_the_outermost_call_of_a_general_transaction_counts() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		bind(&Bob.pair(), &key(2));
		let inner = Hybrid::new(&Alice.pair(), &k, remark(1), 0, 0).as_call();

		// in a plain signed transaction
		assert_eq!(invalid(plain(&Alice.pair(), inner.clone(), 0)), InvalidTransaction::BadSigner);
		// in an unsigned one
		let bare = UncheckedExtrinsic::from_parts(inner.clone(), Preamble::Bare(5));
		assert!(validate(bare.clone()).is_err());
		assert_eq!(Executive::apply_extrinsic(bare), Ok(Err(DispatchError::BadOrigin)));
		// inside sudo_as, which gives a signed origin for anyone
		let of_bob = Hybrid::new(&Bob.pair(), &key(2), remark(1), 0, 0).as_call();
		let sudo_as: RuntimeCall = pallet_sudo::Call::sudo_as {
			who: Bob.to_account_id().into(),
			call: Box::new(of_bob),
		}
		.into();
		assert_ok!(apply(plain(&Alice.pair(), sudo_as, 0)));
		let sudo_result = System::events()
			.into_iter()
			.find_map(|e| match e.event {
				RuntimeEvent::Sudo(pallet_sudo::Event::SudoAsDone { sudo_result }) =>
					Some(sudo_result),
				_ => None,
			})
			.unwrap();
		assert_eq!(sudo_result.unwrap_err().stripped(), not_authorized().stripped());
		// inside another dispatch_as
		let nested = Hybrid::new(&Alice.pair(), &k, inner, 1, 0).tx();
		assert_eq!(
			apply(nested).unwrap_err().stripped(),
			not_authorized().stripped()
		);
	});
}

#[test]
fn a_general_transaction_of_any_other_call_is_still_refused() {
	new_test_ext().execute_with(|| {
		let tx = UncheckedExtrinsic::new_transaction(remark(1), extension(0, 0));
		assert_eq!(invalid(tx), InvalidTransaction::UnknownOrigin);
	});
}

#[test]
fn it_carries_the_inner_calls_class_and_weight() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		// an inherent cannot be smuggled in
		let set_time: RuntimeCall = TimestampCall::set { now: 1 }.into();
		assert_eq!(
			validate(Hybrid::new(&Alice.pair(), &k, set_time, 0, 0).tx()),
			Err(InvalidTransaction::MandatoryValidation.into())
		);
		// a call too heavy for a block is refused, as when sent directly
		let heavy: RuntimeCall = pallet_sudo::Call::sudo_unchecked_weight {
			call: Box::new(remark(1)),
			weight: RuntimeBlockWeights::get().max_block,
		}
		.into();
		assert_eq!(
			validate(Hybrid::new(&Alice.pair(), &k, heavy, 0, 0).tx()),
			Err(InvalidTransaction::ExhaustsResources.into())
		);
		// the signature check is charged to the extension, on dispatch_as only
		let ext = extension(0, 0);
		let hybrid = Hybrid::new(&Alice.pair(), &k, remark(1), 0, 0).as_call();
		let verify = pallet_pq_keys::weights::MLDSA87_VERIFY_REF_TIME;
		assert!(ext.weight(&hybrid).ref_time() > verify);
		assert!(ext.weight(&remark(1)).ref_time() < verify);
	});
}

#[test]
fn sudo_works_through_the_bound_key_and_stays_free() {
	new_test_ext().execute_with(|| {
		let (alice, k) = (Alice.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		let before = free(&alice);
		let sudo: RuntimeCall = pallet_sudo::Call::sudo {
			call: Box::new(PqCall::set_binding_open { open: false }.into()),
		}
		.into();
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, sudo, 0, 0).tx()));
		assert!(!pallet_pq_keys::BindingOpen::<Runtime>::get());
		// `sudo` refunds its fee; the wrapper passes that on
		assert_eq!(free(&alice), before);
	});
}

// ---- pq_only ----

fn set_pq_only(on: bool) -> RuntimeCall {
	PqCall::set_pq_only { on }.into()
}

const PQ_ONLY: InvalidTransaction = InvalidTransaction::Custom(pallet_pq_keys::INVALID_PQ_ONLY);

#[test]
fn a_pq_only_account_signs_only_through_its_bound_key() {
	new_test_ext().execute_with(|| {
		let (alice, k) = (Alice.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		let pooled = plain(&Alice.pair(), remark(1), 2);
		// off by default, and a plain signature cannot turn it on
		assert!(!PqKeys::is_pq_only(&alice));
		assert_eq!(
			apply(plain(&Alice.pair(), set_pq_only(true), 0)).unwrap_err().stripped(),
			not_authorized().stripped()
		);

		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, set_pq_only(true), 1, 0).tx()));
		assert!(PqKeys::is_pq_only(&alice));
		// one signed before the flag was set is refused too
		assert_eq!(invalid(pooled), PQ_ONLY);
		assert_eq!(invalid(plain(&Alice.pair(), set_pq_only(false), 2)), PQ_ONLY);
		// a dispatch_as in a plain signed transaction is still a plain signed transaction
		let wrapped = Hybrid::new(&Alice.pair(), &k, remark(1), 2, 0).as_call();
		assert_eq!(invalid(plain(&Alice.pair(), wrapped, 2)), PQ_ONLY);
		assert_eq!(nonce(&alice), 2);

		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, remark(1), 2, 0).tx()));
		// nobody else is affected
		assert_ok!(apply(plain(&Bob.pair(), remark(1), 0)));

		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, set_pq_only(false), 3, 0).tx()));
		assert_ok!(apply(plain(&Alice.pair(), remark(1), 4)));
	});
}

#[test]
fn a_pq_only_account_keeps_a_way_to_sign() {
	new_test_ext().execute_with(|| {
		let (alice, k1, k2) = (Alice.to_account_id(), key(1), key(2));
		bind(&Alice.pair(), &k1);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k1, set_pq_only(true), 0, 0).tx()));
		let revoke = |k: &PqKey| -> RuntimeCall {
			let epoch = Epochs::<Runtime>::get(&alice);
			let message = PqKeys::revoke_message(&alice, epoch, &pk_hash(k));
			PqCall::revoke {
				pk: pk(k).try_into().unwrap(),
				signature: pq_sign(k, &message).try_into().unwrap(),
			}
			.into()
		};
		// revoke is refused, and a failing inner call leaves nothing behind (`apply` checks)
		assert_eq!(
			apply(Hybrid::new(&Alice.pair(), &k1, revoke(&k1), 1, 0).tx()).unwrap_err().stripped(),
			DispatchError::from(pallet_pq_keys::Error::<Runtime>::PqOnlyAccount).stripped()
		);
		// rotate hands over, and the flag stays
		let epoch = Epochs::<Runtime>::get(&alice);
		let rotate = PqCall::rotate {
			old_pk: pk(&k1).try_into().unwrap(),
			old_signature: pq_sign(
				&k1,
				&PqKeys::rotate_message(&alice, epoch, &pk_hash(&k1), PqScheme::MlDsa87, &pk_hash(&k2)),
			)
			.try_into()
			.unwrap(),
			new_scheme: PqScheme::MlDsa87,
			new_pk: pk(&k2).try_into().unwrap(),
			new_proof: pq_sign(
				&k2,
				&PqKeys::bind_message(&alice, PqScheme::MlDsa87, epoch, &pk_hash(&k2)),
			)
			.try_into()
			.unwrap(),
		};
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k1, rotate.into(), 2, 0).tx()));
		assert_eq!(invalid(plain(&Alice.pair(), remark(1), 3)), PQ_ONLY);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k2, remark(1), 3, 0).tx()));

		// a flag left without a key (109's `revoke`, after a rollback) does not lock it out
		Bindings::<Runtime>::remove(&alice);
		assert_ok!(apply(plain(&Alice.pair(), remark(1), 4)));
	});
}

#[test]
fn nobody_sets_pq_only_for_someone_else() {
	new_test_ext().execute_with(|| {
		bind(&Alice.pair(), &key(1));
		// Alice is Root: through her own bound key, `sudo_as` still does not reach Bob's flag
		let for_bob: RuntimeCall = pallet_sudo::Call::sudo_as {
			who: Bob.to_account_id().into(),
			call: Box::new(set_pq_only(true)),
		}
		.into();
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &key(1), for_bob, 0, 0).tx()));
		assert!(!PqKeys::is_pq_only(&Bob.to_account_id()));
	});
}

#[test]
fn a_pq_only_sudo_and_multisig_member_act_through_dispatch_as() {
	new_test_ext().execute_with(|| {
		let (alice, bob, k) = (Alice.to_account_id(), Bob.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, set_pq_only(true), 0, 0).tx()));

		let sudo: RuntimeCall = pallet_sudo::Call::sudo {
			call: Box::new(PqCall::set_binding_open { open: false }.into()),
		}
		.into();
		assert_eq!(invalid(plain(&Alice.pair(), sudo.clone(), 1)), PQ_ONLY);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, sudo, 1, 0).tx()));
		assert!(!pallet_pq_keys::BindingOpen::<Runtime>::get());

		// a 2-of-2 of Alice and Bob sends 1 MAI: Alice approves with both keys, Bob plainly
		let mut members = vec![alice.clone(), bob.clone()];
		members.sort();
		let shared = Multisig::multi_account_id(&members, 2);
		assert_ok!(apply(plain(
			&Bob.pair(),
			BalancesCall::transfer_keep_alive { dest: shared.into(), value: 5 * UNIT }.into(),
			0
		)));
		let approve = |other: &AccountId, timepoint| -> RuntimeCall {
			pallet_multisig::Call::as_multi {
				threshold: 2,
				other_signatories: vec![other.clone()],
				maybe_timepoint: timepoint,
				call: Box::new(send(UNIT)),
				max_weight: frame_support::weights::Weight::from_parts(1_000_000_000, 10_000),
			}
			.into()
		};
		let timepoint = Multisig::timepoint();
		assert_ok!(apply(plain(&Bob.pair(), approve(&alice, None), 1)));
		assert_eq!(invalid(plain(&Alice.pair(), approve(&bob, Some(timepoint)), 2)), PQ_ONLY);
		assert_ok!(apply(
			Hybrid::new(&Alice.pair(), &k, approve(&bob, Some(timepoint)), 2, 0).tx()
		));
		assert_eq!(free(&Charlie.to_account_id()), UNIT);
	});
}

#[test]
fn pre_signed_nft_calls_of_a_pq_only_signer_are_refused() {
	use frame_support::traits::Contains;
	new_test_ext().execute_with(|| {
		let (alice, k) = (Alice.to_account_id(), key(1));
		bind(&Alice.pair(), &k);
		let call: RuntimeCall = pallet_nfts::Call::set_attributes_pre_signed {
			data: pallet_nfts::PreSignedAttributes {
				collection: 0,
				item: 0,
				attributes: vec![],
				namespace: pallet_nfts::AttributeNamespace::CollectionOwner,
				deadline: 100,
			},
			signature: Alice.pair().sign(b"").into(),
			signer: alice.clone(),
		}
		.into();
		let mint: RuntimeCall = pallet_nfts::Call::mint_pre_signed {
			mint_data: Box::new(pallet_nfts::PreSignedMint {
				collection: 0,
				item: 0,
				attributes: vec![],
				metadata: vec![],
				only_account: None,
				deadline: 100,
				mint_price: None,
			}),
			signature: Alice.pair().sign(b"").into(),
			signer: alice.clone(),
		}
		.into();
		let filtered = || frame_system::Error::<Runtime>::CallFiltered;
		let by_bob = |call: &RuntimeCall, n| apply(plain(&Bob.pair(), call.clone(), n)).unwrap_err();
		for (i, call) in [&call, &mint].into_iter().enumerate() {
			assert!(configs::NoPreSignedForPqOnly::contains(call));
			assert_ne!(by_bob(call, i as u32).stripped(), DispatchError::from(filtered()).stripped());
		}
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, set_pq_only(true), 0, 0).tx()));
		for (i, call) in [&call, &mint].into_iter().enumerate() {
			assert_eq!(
				by_bob(call, 2 + i as u32).stripped(),
				DispatchError::from(filtered()).stripped()
			);
		}
		// another signer's are not
		let mut of_bob = call;
		if let RuntimeCall::Nfts(pallet_nfts::Call::set_attributes_pre_signed { signer, .. }) =
			&mut of_bob
		{
			*signer = Bob.to_account_id();
		}
		assert_ne!(by_bob(&of_bob, 4).stripped(), DispatchError::from(filtered()).stripped());
	});
}

// ---- what a later change must not break by accident ----

/// Before changing this list, check the rules `AuthorizeBoundKey` depends on:
/// - an extension before it must encode to nothing (its data would not be signed);
/// - every extension that reads the signer, or whose data must be signed, comes after it;
/// - an extension that sets a signer comes before it, so that it can refuse a `pq_only` one.
#[test]
fn the_transaction_extensions_are_in_a_reviewed_order() {
	let order: Vec<_> = <TxExtension as TransactionExtension<RuntimeCall>>::metadata()
		.into_iter()
		.map(|e| e.identifier)
		.collect();
	assert_eq!(
		order,
		[
			"AuthorizeCall",
			"AuthorizeBoundKey",
			"CheckNonZeroSender",
			"CheckSpecVersion",
			"CheckTxVersion",
			"CheckGenesis",
			"CheckMortality",
			"CheckNonce",
			"CheckWeight",
			"ChargeTransactionPayment",
			"CheckMetadataHash",
			"WeightReclaim",
		]
	);
	assert!(frame_system::AuthorizeCall::<Runtime>::new().encode().is_empty());
}

/// A short plain transaction is signed as is, and starts with its pallet's index. No pallet may have
/// an index that one of this pallet's statements starts with, so that neither can be read as the other.
#[test]
fn no_pallet_index_starts_like_a_signed_statement() {
	use frame_support::traits::PalletsInfoAccess;
	new_test_ext().execute_with(|| {
		let (who, h) = (Alice.to_account_id(), [0; 32]);
		let reserved = [
			PqKeys::bind_message(&who, PqScheme::MlDsa87, 0, &h)[0],
			PqKeys::rotate_message(&who, 0, &h, PqScheme::MlDsa87, &h)[0],
			PqKeys::revoke_message(&who, 0, &h)[0],
			PqKeys::dispatch_message(&who, 0, 0, &h, &h)[0],
			b"<Bytes>"[0],
		];
		assert_eq!(reserved, [16, 24, 24, 44, 60]);
		for pallet in AllPalletsWithSystem::infos() {
			assert!(!reserved.contains(&(pallet.index as u8)), "{} needs another index", pallet.name);
		}
	});
}

/// Stands for an extension added after ours that sets a signer from one classical signature.
#[derive(
	codec::Encode, codec::Decode, codec::DecodeWithMemTracking, Clone, Eq, PartialEq, Debug,
	scale_info::TypeInfo,
)]
struct SetsSigner(AccountId);
impl TransactionExtension<RuntimeCall> for SetsSigner {
	const IDENTIFIER: &'static str = "SetsSigner";
	type Implicit = ();
	type Val = ();
	type Pre = ();
	fn weight(&self, _: &RuntimeCall) -> frame_support::weights::Weight {
		Default::default()
	}
	fn validate(
		&self,
		_origin: RuntimeOrigin,
		_call: &RuntimeCall,
		_info: &frame_support::dispatch::DispatchInfo,
		_len: usize,
		_implicit: (),
		_implication: &impl sp_runtime::traits::Implication,
		_source: TransactionSource,
	) -> sp_runtime::traits::ValidateResult<(), RuntimeCall> {
		Ok((Default::default(), (), RuntimeOrigin::signed(self.0.clone())))
	}
	sp_runtime::impl_tx_ext_default!(RuntimeCall; prepare);
}

#[test]
fn a_signer_set_by_a_later_extension_does_not_get_past_pq_only() {
	use frame_support::dispatch::GetDispatchInfo;
	use sp_runtime::traits::DispatchTransaction;
	new_test_ext().execute_with(|| {
		let k = key(1);
		bind(&Alice.pair(), &k);
		assert_ok!(apply(Hybrid::new(&Alice.pair(), &k, set_pq_only(true), 0, 0).tx()));
		let prepared = |who: AccountId| {
			let call = remark(1);
			(pallet_pq_keys::AuthorizeBoundKey::<Runtime>::new(), SetsSigner(who))
				.validate_and_prepare(RuntimeOrigin::none(), &call, &call.get_dispatch_info(), 0, 0)
				.map(|_| ())
		};
		assert_eq!(prepared(Alice.to_account_id()), Err(PQ_ONLY.into()));
		// only a `pq_only` account is held to it
		assert_ok!(prepared(Bob.to_account_id()));
	});
}

/// Every call of the runtime. **Adding one here is a decision about `pq_only` accounts:** can it act
/// for an account other than the one that sent the transaction (a proxy, a relayed or pre-signed
/// call, a call with `#[pallet::authorize]`)? If so it must refuse a `pq_only` one, or be filtered in
/// `NoPreSignedForPqOnly`, before it goes on this list. (Run with `-p` for this package: another crate
/// that turns on `frame-system/experimental` adds a call to the list.)
#[test]
fn every_call_was_reviewed_for_pq_only() {
	use frame_support::traits::GetCallMetadata;
	let calls: Vec<String> = RuntimeCall::get_module_names()
		.iter()
		.map(|m| format!("{m}: {}", RuntimeCall::get_call_names(m).join(" ")))
		.collect();
	assert_eq!(calls, REVIEWED_CALLS);
}

const REVIEWED_CALLS: &[&str] = &[
	"System: remark set_heap_pages set_code set_code_without_checks set_storage \
		kill_storage kill_prefix remark_with_event authorize_upgrade \
		authorize_upgrade_without_checks apply_authorized_upgrade",
	"Timestamp: set",
	"Grandpa: report_equivocation report_equivocation_unsigned note_stalled",
	"Balances: transfer_allow_death force_transfer transfer_keep_alive transfer_all \
		force_unreserve upgrade_accounts force_set_balance force_adjust_total_issuance burn",
	"Sudo: sudo sudo_unchecked_weight set_key sudo_as remove_key",
	"Template: do_something cause_error",
	"ValidatorSet: add_validator remove_validator",
	"Session: set_keys purge_keys",
	"Nfts: create force_create destroy mint force_mint burn transfer redeposit \
		lock_item_transfer unlock_item_transfer lock_collection transfer_ownership set_team \
		force_collection_owner force_collection_config approve_transfer cancel_approval \
		clear_all_transfer_approvals lock_item_properties set_attribute force_set_attribute \
		clear_attribute approve_item_attributes cancel_item_attributes_approval set_metadata \
		clear_metadata set_collection_metadata clear_collection_metadata \
		set_accept_ownership set_collection_max_supply update_mint_settings set_price \
		buy_item pay_tips create_swap cancel_swap claim_swap mint_pre_signed \
		set_attributes_pre_signed",
	"Metarium: force_add_node_to_scribe_set set_scribe_admin \
		force_remove_node_from_scribe_set node_updated set_principal_channel \
		force_update_node force_add_node_to_custodian_set set_custodian_admin \
		force_remove_node_from_custodian_set channel_added channel_book_uuid_set \
		channel_configurator_updated force_unarchive_channel \
		channel_transfer_acceptance_toggled channel_transferred channel_archived \
		channel_pause_toggled node_added_to_channel_actant_set \
		node_removed_from_channel_actant_set node_added_to_channel_listener_set \
		node_removed_from_channel_listener_set channel_maker_updated \
		channel_metadata_updated channel_functional_metadata_updated \
		channel_adhoc_arikuri_policy_set channel_commit_policy_set \
		channel_custodian_metadata_commit_thread_lock_requested \
		channel_custodian_metadata_commit_thread_lock_release_requested \
		force_release_channel_custodian_metadata_commit_thread_lock \
		channel_custodian_metadata_updated channel_custodian_metadata_updated_with_arikuris \
		arikuri_added arikuri_deleted arikuri_transfers_accepted arikuris_transferred \
		force_update_arikuri channel_namespace_marked channel_parent_set channel_sealed_set \
		channel_added_under",
	"Multisig: as_multi_threshold_1 as_multi approve_as_multi cancel_as_multi \
		poke_deposit",
	"PqKeys: bind rotate revoke set_binding_open dispatch_as set_pq_only",
];
