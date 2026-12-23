use crate::{mock::*, *};
use frame_support::{assert_noop, assert_ok, BoundedVec};
use frame_system::RawOrigin;
use ml_dsa::{Keypair as _, MlDsa87, Seed, SigningKey};
use sp_core::{ed25519, sr25519, Pair};
use sp_runtime::{AccountId32, DispatchError, MultiSignature};

fn alice_pair() -> sr25519::Pair {
	sr25519::Pair::from_seed(&[1u8; 32])
}
fn bob_pair() -> sr25519::Pair {
	sr25519::Pair::from_seed(&[2u8; 32])
}
#[allow(non_snake_case)]
fn ALICE() -> AccountId32 {
	alice_pair().public().into()
}
#[allow(non_snake_case)]
fn BOB() -> AccountId32 {
	bob_pair().public().into()
}

/// The account's own key's signature over `msg`.
fn owner_sig(who: &AccountId32, msg: &[u8]) -> MultiSignature {
	let pair = if *who == ALICE() { alice_pair() } else if *who == BOB() { bob_pair() } else { panic!("no key") };
	MultiSignature::Sr25519(pair.sign(msg))
}

/// The owner's signature over the bind statement for `sk` at `who`'s current epoch.
fn owner_bind_sig(who: &AccountId32, sk: &SigningKey<MlDsa87>) -> MultiSignature {
	let epoch = Epochs::<Test>::get(who);
	owner_sig(who, &PqKeys::bind_message(who, PqScheme::MlDsa87, epoch, &hash(sk)))
}

fn key(n: u8) -> SigningKey<MlDsa87> {
	SigningKey::<MlDsa87>::from_seed(&Seed::from([n; 32]))
}

fn pk_bytes(sk: &SigningKey<MlDsa87>) -> Vec<u8> {
	sk.verifying_key().encode().as_slice().to_vec()
}

fn pk(sk: &SigningKey<MlDsa87>) -> PublicKeyOf {
	BoundedVec::try_from(pk_bytes(sk)).unwrap()
}

fn sign_ctx(sk: &SigningKey<MlDsa87>, msg: &[u8], ctx: &[u8]) -> SignatureOf {
	let sig = sk.expanded_key().sign_deterministic(msg, ctx).unwrap();
	BoundedVec::try_from(sig.encode().as_slice().to_vec()).unwrap()
}

fn sign(sk: &SigningKey<MlDsa87>, msg: &[u8]) -> SignatureOf {
	sign_ctx(sk, msg, CONTEXT)
}

fn hash(sk: &SigningKey<MlDsa87>) -> [u8; 32] {
	sp_io::hashing::blake2_256(&pk_bytes(sk))
}

/// The proof `who` needs to bind `sk` at its current epoch.
fn bind_proof(who: &AccountId32, sk: &SigningKey<MlDsa87>) -> SignatureOf {
	let epoch = Epochs::<Test>::get(who);
	sign(sk, &PqKeys::bind_message(who, PqScheme::MlDsa87, epoch, &hash(sk)))
}

fn do_bind(who: &AccountId32, sk: &SigningKey<MlDsa87>) {
	let proof = bind_proof(who, sk);
	let owner = owner_bind_sig(who, sk);
	assert_ok!(PqKeys::bind(
		RawOrigin::Signed(who.clone()).into(),
		PqScheme::MlDsa87,
		pk(sk),
		proof,
		owner
	));
}

fn rotate_args(
	who: &AccountId32,
	old: &SigningKey<MlDsa87>,
	new: &SigningKey<MlDsa87>,
) -> (SignatureOf, SignatureOf) {
	let epoch = Epochs::<Test>::get(who);
	let rot = PqKeys::rotate_message(who, epoch, &hash(old), PqScheme::MlDsa87, &hash(new));
	(sign(old, &rot), sign(new, &PqKeys::bind_message(who, PqScheme::MlDsa87, epoch, &hash(new))))
}

// ---- the verifier against the shared vectors (pyca `cryptography`, mnem-archivist F1) ----

#[test]
fn shared_vectors_keygen_verify_and_must_fail() {
	let doc: serde_json::Value =
		serde_json::from_str(include_str!("test-vectors/pq-identity-v1.json")).unwrap();
	let h = |v: &serde_json::Value| hex::decode(v.as_str().unwrap()).unwrap();
	let message = h(&doc["message_hex"]);
	let vectors = doc["vectors"].as_array().unwrap();
	assert!(!vectors.is_empty());
	let (mut good, mut bad) = (0, 0);
	for v in vectors {
		let seed: [u8; 32] = h(&v["mldsa87_seed_hex"]).try_into().unwrap();
		let pk = h(&v["mldsa87_pub_hex"]);
		// keygen agrees with pyca's from_seed_bytes
		let sk = SigningKey::<MlDsa87>::from_seed(&Seed::from(seed));
		assert_eq!(pk_bytes(&sk), pk, "{}: keygen", v["name"]);
		assert_eq!(pk.len() as u32, MLDSA87_PK_LEN);
		for s in v["mldsa87_signatures"].as_array().unwrap() {
			let sig = h(&s["signature_hex"]);
			assert_eq!(sig.len() as u32, MLDSA87_SIG_LEN);
			assert!(verify_mldsa87(&pk, &message, &h(&s["context_hex"]), &sig), "{}", v["name"]);
			good += 1;
		}
		for f in v["must_fail"].as_array().unwrap() {
			assert_eq!(f["expect"], "reject");
			let ok = verify_mldsa87(
				&pk,
				&h(&f["message_hex"]),
				&h(&f["context_hex"]),
				&h(&f["signature_hex"]),
			);
			assert!(!ok, "{}: must fail: {}", v["name"], f["reason"]);
			bad += 1;
		}
	}
	assert!(good > 0 && bad > 0);
}

#[test]
fn malformed_inputs_are_false_not_panics() {
	let sk = key(9);
	let sig = sign(&sk, b"m");
	assert!(verify_mldsa87(&pk_bytes(&sk), b"m", CONTEXT, &sig));
	assert!(!verify_mldsa87(&[], b"m", CONTEXT, &sig));
	assert!(!verify_mldsa87(&pk_bytes(&sk)[1..], b"m", CONTEXT, &sig));
	assert!(!verify_mldsa87(&pk_bytes(&sk), b"m", CONTEXT, &[]));
	assert!(!verify_mldsa87(&pk_bytes(&sk), b"m", CONTEXT, &[0u8; MLDSA87_SIG_LEN as usize]));
	assert!(!verify_mldsa87(&pk_bytes(&sk), b"m", &[0u8; 256], &sig));
}

// ---- the wire format clients reproduce ----

#[test]
fn statements_have_the_documented_layout() {
	new_test_ext().execute_with(|| {
		let ph = [0xabu8; 32];
		let nh = [0xcdu8; 32];
		let mut bind = vec![4 << 2];
		bind.extend_from_slice(b"bind");
		bind.extend_from_slice(GENESIS.as_bytes());
		bind.extend_from_slice(ALICE().as_ref());
		bind.push(0); // MlDsa87
		bind.extend_from_slice(&7u32.to_le_bytes());
		bind.extend_from_slice(&ph);
		assert_eq!(PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 7, &ph), bind);

		let mut rot = vec![6 << 2];
		rot.extend_from_slice(b"rotate");
		rot.extend_from_slice(GENESIS.as_bytes());
		rot.extend_from_slice(ALICE().as_ref());
		rot.extend_from_slice(&7u32.to_le_bytes());
		rot.extend_from_slice(&ph);
		rot.push(0);
		rot.extend_from_slice(&nh);
		assert_eq!(PqKeys::rotate_message(&ALICE(), 7, &ph, PqScheme::MlDsa87, &nh), rot);

		let mut rev = vec![6 << 2];
		rev.extend_from_slice(b"revoke");
		rev.extend_from_slice(GENESIS.as_bytes());
		rev.extend_from_slice(ALICE().as_ref());
		rev.extend_from_slice(&7u32.to_le_bytes());
		rev.extend_from_slice(&ph);
		assert_eq!(PqKeys::revoke_message(&ALICE(), 7, &ph), rev);

		// the mock's nonce type; a Metarium runtime's is `u32`
		const NONCE: <Test as frame_system::Config>::Nonce = 9;
		let mut dis = vec![11 << 2];
		dis.extend_from_slice(b"dispatch_as");
		dis.extend_from_slice(GENESIS.as_bytes());
		dis.extend_from_slice(ALICE().as_ref());
		dis.extend_from_slice(&7u32.to_le_bytes());
		dis.extend_from_slice(&NONCE.to_le_bytes());
		dis.extend_from_slice(&ph);
		dis.extend_from_slice(&nh);
		assert_eq!(PqKeys::dispatch_message(&ALICE(), 7, NONCE, &ph, &nh), dis);
	});
}

// ---- bind ----

#[test]
fn bind_records_the_key_and_moves_the_epoch() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		do_bind(&ALICE(), &k);
		let b = Bindings::<Test>::get(&ALICE()).unwrap();
		assert_eq!(b.scheme, PqScheme::MlDsa87);
		assert_eq!(b.pk_hash, hash(&k));
		assert_eq!(b.bound_at, 1);
		assert_eq!(Epochs::<Test>::get(&ALICE()), 1);
		System::assert_last_event(
			Event::Bound { who: ALICE(), scheme: PqScheme::MlDsa87, pk_hash: hash(&k), epoch: 1 }.into(),
		);
		assert!(Bindings::<Test>::get(&BOB()).is_none());
	});
}

#[test]
fn bind_needs_a_signed_origin() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		let proof = bind_proof(&ALICE(), &k);
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Root.into(),
				PqScheme::MlDsa87,
				pk(&k),
				proof.clone(),
				owner_bind_sig(&ALICE(), &k)
			),
			DispatchError::BadOrigin
		);
		assert_noop!(
			PqKeys::bind(RawOrigin::None.into(), PqScheme::MlDsa87, pk(&k), proof, owner_bind_sig(&ALICE(), &k)),
			DispatchError::BadOrigin
		);
	});
}

#[test]
fn a_bound_account_cannot_bind_again() {
	new_test_ext().execute_with(|| {
		do_bind(&ALICE(), &key(1));
		let k2 = key(2);
		let proof = bind_proof(&ALICE(), &k2);
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&k2),
				proof,
				owner_bind_sig(&ALICE(), &k2)
			),
			Error::<Test>::AlreadyBound
		);
	});
}

#[test]
fn bind_refuses_a_proof_that_does_not_name_this_bind() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		let other = key(2);
		let h = hash(&k);
		let owner = owner_bind_sig(&ALICE(), &k);
		let bad = |proof: SignatureOf| {
			assert_noop!(
				PqKeys::bind(
					RawOrigin::Signed(ALICE()).into(),
					PqScheme::MlDsa87,
					pk(&k),
					proof,
					owner.clone()
				),
				Error::<Test>::BadProof
			);
		};
		// signed by another key
		bad(sign(&other, &PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &h)));
		// for another account
		bad(sign(&k, &PqKeys::bind_message(&BOB(), PqScheme::MlDsa87, 0, &h)));
		// at another epoch
		bad(sign(&k, &PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 1, &h)));
		// without the pallet's context string
		bad(sign_ctx(&k, &PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &h), b""));
		// another action's statement
		bad(sign(&k, &PqKeys::revoke_message(&ALICE(), 0, &h)));
		// on another chain
		let on_other_chain = {
			let real = PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &h);
			frame_system::BlockHash::<Test>::insert(0u64, sp_core::H256::repeat_byte(0x11));
			let m = PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &h);
			frame_system::BlockHash::<Test>::insert(0u64, GENESIS);
			assert_ne!(real, m);
			m
		};
		bad(sign(&k, &on_other_chain));
		// garbage
		bad(BoundedVec::try_from(vec![0u8; MLDSA87_SIG_LEN as usize]).unwrap());
		bad(BoundedVec::default());
	});
}

#[test]
fn bind_refuses_a_key_of_the_wrong_length() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		let short: PublicKeyOf = BoundedVec::try_from(pk_bytes(&k)[..100].to_vec()).unwrap();
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				short,
				bind_proof(&ALICE(), &k),
				owner_bind_sig(&ALICE(), &k)
			),
			Error::<Test>::BadKeyLength
		);
	});
}

// ---- binding_open ----

#[test]
fn closing_binding_stops_new_binds_and_only_admin_can_close() {
	new_test_ext().execute_with(|| {
		assert!(BindingOpen::<Test>::get(), "open by default, on an upgraded chain too");
		assert_noop!(
			PqKeys::set_binding_open(RawOrigin::Signed(ALICE()).into(), false),
			DispatchError::BadOrigin
		);
		assert_ok!(PqKeys::set_binding_open(RawOrigin::Root.into(), false));
		System::assert_last_event(Event::BindingOpenSet { open: false }.into());
		let k = key(1);
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&k),
				bind_proof(&ALICE(), &k),
				owner_bind_sig(&ALICE(), &k)
			),
			Error::<Test>::BindingClosed
		);
		assert_ok!(PqKeys::set_binding_open(RawOrigin::Root.into(), true));
		do_bind(&ALICE(), &k);
	});
}

// ---- rotate ----

#[test]
fn rotate_replaces_the_key_with_the_bound_keys_word() {
	new_test_ext().execute_with(|| {
		let (k1, k2) = (key(1), key(2));
		do_bind(&ALICE(), &k1);
		System::set_block_number(5);
		let (old_sig, new_proof) = rotate_args(&ALICE(), &k1, &k2);
		assert_ok!(PqKeys::rotate(
			RawOrigin::Signed(ALICE()).into(),
			pk(&k1),
			old_sig.clone(),
			PqScheme::MlDsa87,
			pk(&k2),
			new_proof.clone()
		));
		let b = Bindings::<Test>::get(&ALICE()).unwrap();
		assert_eq!((b.pk_hash, b.bound_at), (hash(&k2), 5));
		assert_eq!(Epochs::<Test>::get(&ALICE()), 2);
		System::assert_last_event(
			Event::Rotated { who: ALICE(), scheme: PqScheme::MlDsa87, pk_hash: hash(&k2), epoch: 2 }
				.into(),
		);
		// the same statements cannot be replayed
		assert_noop!(
			PqKeys::rotate(
				RawOrigin::Signed(ALICE()).into(),
				pk(&k2),
				old_sig,
				PqScheme::MlDsa87,
				pk(&k1),
				new_proof
			),
			Error::<Test>::BadSignature
		);
	});
}

#[test]
fn rotate_refuses_without_the_bound_key() {
	new_test_ext().execute_with(|| {
		let (k1, k2, k3) = (key(1), key(2), key(3));
		let rot = |old_pk: &SigningKey<MlDsa87>, old_sig, new_proof| {
			PqKeys::rotate(
				RawOrigin::Signed(ALICE()).into(),
				pk(old_pk),
				old_sig,
				PqScheme::MlDsa87,
				pk(&k2),
				new_proof,
			)
		};
		let (s, p) = rotate_args(&ALICE(), &k1, &k2);
		assert_noop!(rot(&k1, s, p), Error::<Test>::NotBound);

		do_bind(&ALICE(), &k1);
		// naming another key as the old one
		let (s, p) = rotate_args(&ALICE(), &k3, &k2);
		assert_noop!(rot(&k3, s, p), Error::<Test>::KeyMismatch);
		// the bound key named, but the hand-over signed by another key
		let (_, p) = rotate_args(&ALICE(), &k1, &k2);
		let epoch = Epochs::<Test>::get(&ALICE());
		let forged = sign(
			&k3,
			&PqKeys::rotate_message(&ALICE(), epoch, &hash(&k1), PqScheme::MlDsa87, &hash(&k2)),
		);
		assert_noop!(rot(&k1, forged, p), Error::<Test>::BadSignature);
		// the hand-over is good but the new key never proved possession
		let (s, _) = rotate_args(&ALICE(), &k1, &k2);
		let not_k2 = sign(&k3, &PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, epoch, &hash(&k2)));
		assert_noop!(rot(&k1, s, not_k2), Error::<Test>::BadProof);
		// a hand-over signed for a different new key
		let (s, _) = rotate_args(&ALICE(), &k1, &k3);
		let (_, p) = rotate_args(&ALICE(), &k1, &k2);
		assert_noop!(rot(&k1, s, p), Error::<Test>::BadSignature);
	});
}

#[test]
fn rotate_to_the_same_key_is_refused() {
	new_test_ext().execute_with(|| {
		let k1 = key(1);
		do_bind(&ALICE(), &k1);
		let (s, p) = rotate_args(&ALICE(), &k1, &k1);
		assert_noop!(
			PqKeys::rotate(RawOrigin::Signed(ALICE()).into(), pk(&k1), s, PqScheme::MlDsa87, pk(&k1), p),
			Error::<Test>::SameKey
		);
	});
}

#[test]
fn rotate_and_revoke_still_work_once_binding_is_closed() {
	new_test_ext().execute_with(|| {
		let (k1, k2) = (key(1), key(2));
		do_bind(&ALICE(), &k1);
		assert_ok!(PqKeys::set_binding_open(RawOrigin::Root.into(), false));
		let (s, p) = rotate_args(&ALICE(), &k1, &k2);
		assert_ok!(PqKeys::rotate(
			RawOrigin::Signed(ALICE()).into(),
			pk(&k1),
			s,
			PqScheme::MlDsa87,
			pk(&k2),
			p
		));
		let epoch = Epochs::<Test>::get(&ALICE());
		let sig = sign(&k2, &PqKeys::revoke_message(&ALICE(), epoch, &hash(&k2)));
		assert_ok!(PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k2), sig));
		// and, closed, the account cannot bind again
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&k1),
				bind_proof(&ALICE(), &k1),
				owner_bind_sig(&ALICE(), &k1)
			),
			Error::<Test>::BindingClosed
		);
	});
}

// ---- revoke ----

#[test]
fn revoke_needs_the_bound_key_and_old_proofs_do_not_replay() {
	new_test_ext().execute_with(|| {
		let (k1, k2) = (key(1), key(2));
		let first_proof = bind_proof(&ALICE(), &k1);
		let first_owner = owner_bind_sig(&ALICE(), &k1);
		assert_ok!(PqKeys::bind(
			RawOrigin::Signed(ALICE()).into(),
			PqScheme::MlDsa87,
			pk(&k1),
			first_proof.clone(),
			first_owner.clone()
		));
		let epoch = Epochs::<Test>::get(&ALICE());
		// another key cannot revoke, nor can the bound key with a stale statement
		let by_other = sign(&k2, &PqKeys::revoke_message(&ALICE(), epoch, &hash(&k1)));
		assert_noop!(
			PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k1), by_other),
			Error::<Test>::BadSignature
		);
		let stale = sign(&k1, &PqKeys::revoke_message(&ALICE(), epoch - 1, &hash(&k1)));
		assert_noop!(
			PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k1), stale),
			Error::<Test>::BadSignature
		);
		let by_k2_named = sign(&k2, &PqKeys::revoke_message(&ALICE(), epoch, &hash(&k2)));
		assert_noop!(
			PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k2), by_k2_named),
			Error::<Test>::KeyMismatch
		);

		let sig = sign(&k1, &PqKeys::revoke_message(&ALICE(), epoch, &hash(&k1)));
		assert_ok!(PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k1), sig));
		assert!(Bindings::<Test>::get(&ALICE()).is_none());
		assert_eq!(Epochs::<Test>::get(&ALICE()), 2);
		System::assert_last_event(Event::Revoked { who: ALICE(), pk_hash: hash(&k1), epoch: 2 }.into());

		// the first bind's statements were for epoch 0: neither re-binds the revoked key
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&k1),
				first_proof.clone(),
				first_owner
			),
			Error::<Test>::BadOwnerSignature
		);
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&k1),
				first_proof,
				owner_bind_sig(&ALICE(), &k1)
			),
			Error::<Test>::BadProof
		);
		// a fresh proof can, while binding is open
		do_bind(&ALICE(), &k2);
		assert_eq!(Epochs::<Test>::get(&ALICE()), 3);
	});
}

#[test]
fn revoke_without_a_binding_is_refused() {
	new_test_ext().execute_with(|| {
		let k1 = key(1);
		let sig = sign(&k1, &PqKeys::revoke_message(&ALICE(), 0, &hash(&k1)));
		assert_noop!(
			PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(&k1), sig),
			Error::<Test>::NotBound
		);
	});
}

// ---- the account's own consent ----

#[test]
fn a_signed_origin_without_the_owners_signature_cannot_bind() {
	// What Root can do with `sudo_as`: dispatch as ALICE, holding a PQ key of its own choosing but
	// not ALICE's key. The bind must fail, or Root could squat every unbound account for good.
	new_test_ext().execute_with(|| {
		let squatter = key(7);
		let proof = bind_proof(&ALICE(), &squatter);
		let msg = PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &hash(&squatter));
		let by_bob = MultiSignature::Sr25519(bob_pair().sign(&msg));
		assert_noop!(
			PqKeys::bind(
				RawOrigin::Signed(ALICE()).into(),
				PqScheme::MlDsa87,
				pk(&squatter),
				proof.clone(),
				by_bob
			),
			Error::<Test>::BadOwnerSignature
		);
		// ALICE's key over a different statement does not count either
		let other = owner_sig(&ALICE(), &PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &hash(&key(8))));
		assert_noop!(
			PqKeys::bind(RawOrigin::Signed(ALICE()).into(), PqScheme::MlDsa87, pk(&squatter), proof, other),
			Error::<Test>::BadOwnerSignature
		);
		assert!(Bindings::<Test>::get(&ALICE()).is_none());
	});
}

#[test]
fn a_wallet_signraw_wrapped_owner_signature_is_accepted() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		let msg = PqKeys::bind_message(&ALICE(), PqScheme::MlDsa87, 0, &hash(&k));
		let mut wrapped = b"<Bytes>".to_vec();
		wrapped.extend_from_slice(&msg);
		wrapped.extend_from_slice(b"</Bytes>");
		let owner = MultiSignature::Sr25519(alice_pair().sign(&wrapped));
		assert_ok!(PqKeys::bind(
			RawOrigin::Signed(ALICE()).into(),
			PqScheme::MlDsa87,
			pk(&k),
			bind_proof(&ALICE(), &k),
			owner
		));
	});
}

#[test]
fn an_ed25519_account_binds_with_its_own_key() {
	new_test_ext().execute_with(|| {
		let pair = ed25519::Pair::from_seed(&[5u8; 32]);
		let who: AccountId32 = pair.public().into();
		let k = key(1);
		let msg = PqKeys::bind_message(&who, PqScheme::MlDsa87, 0, &hash(&k));
		let proof = sign(&k, &msg);
		assert_ok!(PqKeys::bind(
			RawOrigin::Signed(who.clone()).into(),
			PqScheme::MlDsa87,
			pk(&k),
			proof,
			MultiSignature::Ed25519(pair.sign(&msg))
		));
		assert!(Bindings::<Test>::contains_key(&who));
	});
}

// ---- dispatch_as: the call alone. The whole pipeline is tested in the runtime crate. ----

#[test]
fn dispatch_as_without_the_extensions_word_is_refused() {
	new_test_ext().execute_with(|| {
		let k = key(1);
		do_bind(&ALICE(), &k);
		let dispatch = |origin: RuntimeOrigin| {
			PqKeys::dispatch_as(
				origin,
				ALICE(),
				0,
				Box::new(frame_system::Call::remark_with_event { remark: vec![1] }.into()),
				pk(&k),
				owner_sig(&ALICE(), b""),
				BoundedVec::default(),
			)
		};
		assert_noop!(dispatch(RawOrigin::None.into()), DispatchError::BadOrigin);
		assert_noop!(dispatch(RawOrigin::Root.into()), DispatchError::BadOrigin);
		// a signed origin is what `sudo_as` or a multisig gives: not the bound key's word
		assert_noop!(dispatch(RawOrigin::Signed(ALICE()).into()), Error::<Test>::NotAuthorized);
		// nor is another account's authorisation
		Authorized::<Test>::put(BOB());
		assert_noop!(dispatch(RawOrigin::Signed(ALICE()).into()), Error::<Test>::NotAuthorized);
		assert_noop!(dispatch(RawOrigin::Signed(BOB()).into()), Error::<Test>::NotAuthorized);
		// one authorisation, one dispatch
		Authorized::<Test>::put(ALICE());
		assert_ok!(dispatch(RawOrigin::Signed(ALICE()).into()));
		System::assert_last_event(Event::DispatchedAs { who: ALICE(), pk_hash: hash(&k) }.into());
		assert_noop!(dispatch(RawOrigin::Signed(ALICE()).into()), Error::<Test>::NotAuthorized);
	});
}

// ---- pq_only: the call alone ----

#[test]
fn pq_only_is_set_only_from_inside_the_accounts_own_dispatch() {
	new_test_ext().execute_with(|| {
		assert_noop!(PqKeys::set_pq_only(RawOrigin::Root.into(), true), DispatchError::BadOrigin);
		let set = |on| PqKeys::set_pq_only(RawOrigin::Signed(ALICE()).into(), on);
		assert_noop!(set(true), Error::<Test>::NotAuthorized);
		Dispatching::<Test>::put(BOB());
		assert_noop!(set(true), Error::<Test>::NotAuthorized);
		// authorised but not yet dispatching is not enough either
		Dispatching::<Test>::kill();
		Authorized::<Test>::put(ALICE());
		assert_noop!(set(true), Error::<Test>::NotAuthorized);

		do_bind(&ALICE(), &key(1));
		Dispatching::<Test>::put(ALICE());
		assert_ok!(set(true));
		System::assert_last_event(Event::PqOnlySet { who: ALICE(), on: true }.into());
		assert!(PqKeys::is_pq_only(&ALICE()) && !PqKeys::is_pq_only(&BOB()));
		assert_ok!(set(false));
		assert!(!PqKeys::is_pq_only(&ALICE()));
	});
}

#[test]
fn a_pq_only_account_can_rotate_but_not_revoke() {
	new_test_ext().execute_with(|| {
		let (k1, k2) = (key(1), key(2));
		do_bind(&ALICE(), &k1);
		PqOnly::<Test>::insert(ALICE(), ());
		let revoke = |k: &SigningKey<MlDsa87>| {
			let epoch = Epochs::<Test>::get(ALICE());
			let sig = sign(k, &PqKeys::revoke_message(&ALICE(), epoch, &hash(k)));
			PqKeys::revoke(RawOrigin::Signed(ALICE()).into(), pk(k), sig)
		};
		assert_noop!(revoke(&k1), Error::<Test>::PqOnlyAccount);
		let (s, p) = rotate_args(&ALICE(), &k1, &k2);
		assert_ok!(PqKeys::rotate(
			RawOrigin::Signed(ALICE()).into(),
			pk(&k1),
			s,
			PqScheme::MlDsa87,
			pk(&k2),
			p
		));
		assert!(PqKeys::is_pq_only(&ALICE()));
		PqOnly::<Test>::remove(ALICE());
		assert_ok!(revoke(&k2));
	});
}

#[test]
fn binding_again_starts_with_pq_only_off() {
	new_test_ext().execute_with(|| {
		do_bind(&ALICE(), &key(1));
		PqOnly::<Test>::insert(ALICE(), ());
		// what 109's code leaves behind when the account revokes under it
		Bindings::<Test>::remove(ALICE());
		assert!(!PqKeys::is_pq_only(&ALICE()));
		do_bind(&ALICE(), &key(2));
		assert!(!PqKeys::is_pq_only(&ALICE()) && !PqOnly::<Test>::contains_key(ALICE()));
	});
}
