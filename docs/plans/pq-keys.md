# Quantum-safe keys on Metarium (runtime 109)

**Status:** built in `templates/solochain/pallets/pq-keys`, wired into the solochain runtime at pallet
index 13, spec 109 in `chains/metarium.toml`. Nothing is on a live chain until each chain's own
upgrade, on its operator's word.

## Why

A Metarium address *is* its sr25519 public key. A quantum computer that runs Shor's algorithm signs
for every account. No such computer exists yet, so today every signature is still trustworthy, and an
ML-DSA-87 key that an account binds **now** can be trusted after that day. A key bound after it cannot,
because an attacker could bind their own. Binding is the step with a deadline.

## What 109 adds

`pallet-pq-keys`:

| call | origin | also needs | effect |
|---|---|---|---|
| `bind(scheme, pk, proof, owner_signature)` | the account | the new key's signature **and the account's own key's** signature over the `bind` statement; binding open; not already bound | `Bindings[who] = (scheme, blake2_256(pk), block)` |
| `rotate(old_pk, old_sig, new_scheme, new_pk, new_proof)` | the account | the **bound** key's signature over `rotate`, and the new key's over `bind` | replaces the key |
| `revoke(pk, sig)` | the account | the bound key's signature over `revoke` | removes the binding |
| `set_binding_open(open)` | Root | — | opens or closes **new** bindings |

- **Same address.** Nothing that names an account changes: channels, ACLs, books, balances.
- **Signatures** are pure ML-DSA-87 (FIPS 204) with context `metarium/pq-keys/v1`, over the SCALE
  statement documented at the top of `src/lib.rs`. Each statement names the chain's genesis hash, the
  account, and the account's **epoch**, which goes up on every bind, rotate and revoke and never
  resets. A statement works once, on one chain, for one account.
- **The owner's own signature.** A signed origin is not proof that the account's owner agreed:
  Root can dispatch as any account with `sudo_as`. So `bind` also checks the account's own key
  (`MultiSignature`: sr25519, ed25519 or ecdsa) over the same statement, raw or `<Bytes>`-wrapped
  as browser wallets sign. Without it, whoever holds Root could bind its own key to every unbound
  account, permanently. A multisig account has no key of its own and cannot bind; its members do.
- **No Root override.** Root is reached through sr25519 keys too. A Root path that could bind, rotate
  or revoke someone's key would be the forgeable door this pallet closes. A lost key is replaced from
  its backup with `rotate`, or with `revoke` then `bind` while binding is open.
- **Closing binding** (`set_binding_open(false)`) is the cutover step for bindings. `rotate` and
  `revoke` keep working after it, since the bound key authorises them.
- **Verifier.** RustCrypto `ml-dsa` 0.1.1, `no_std`, verify only, compiled into the runtime Wasm (no
  host function, so no node upgrade beyond the runtime). Pinned to 0.1.1 and `module-lattice` 0.2.3
  because the workspace toolchain is Rust 1.86; every published ML-DSA advisory was fixed in
  0.1.0-rc.5. The newer releases' constant-time work is on signing and secret-dependent reduction,
  which the runtime does not do: everything it verifies is public.
- **Cross-checked** against the shared vectors from mnem-archivist (pyca `cryptography`):
  `src/test-vectors/pq-identity-v1.json`. Keygen from the seed, every signature, and every must-fail
  case agree.
- **Weights are provisional** (10 ms per verify), set high on purpose until `frame-omni-bencher` runs
  on reference hardware. A call is ~7.2 KB (2,592-byte key + 4,627-byte signature).
- **Storage** is additive (two maps and a value), so an upgrade needs no migration. `BindingOpen`
  reads as open on an upgraded chain.

## Prerequisites this pallet cannot provide

- **Root must be quantum-safe before the day.** Root can still replace the runtime (`set_code`)
  or write storage directly (`system.set_storage`, `kill_prefix`), so a forged Root could undo any
  binding. Sudo's signatories bind first and become `pq_only` (runtime 110) well before cutover.
- **Multisig governance** stays k-of-n only if each member binds; the multisig account itself
  cannot bind.

## What it does not do yet

- **Runtime 110:** `dispatch_as(account, call, …)` authorised by the bound key through
  `frame_system::AuthorizeCall` (in the extension pipeline today, but no pallet implements
  `#[pallet::authorize]`), plus a `pq_only` flag that refuses an account's plain sr25519 extrinsics.
- **Open for 110:** only `blake2_256(pk)` is stored, so every `dispatch_as` would carry the
  2.6 KB key as well as a 4.6 KB signature (about 7.2 KB per call). Storing the key (2.6 KB per
  account, with a deposit) would halve that. `AuthorizeCall` runs during unpaid pool
  validation, so the ML-DSA verify there needs its own weight and priority policy. `dispatch_as`
  needs its own nonce and its own tag (e.g. `b"call"`); it must not reuse `Epochs`.
- **Cutover:** refuse sr25519 everywhere, close binding, freeze unbound accounts, and turn off
  `pallet-nfts` pre-signed mints (or move them to the hybrid scheme).
- **Consensus** (Aura sr25519, GRANDPA ed25519) and libp2p identities wait for polkadot-sdk.

## Rollout

New chains founded from this source have the pallet from genesis. Existing chains upgrade to 109 one at
a time: a local test chain, then vigneshsundaresan, then iyalkodi, mnembyte and portkey-archives, then
mummai last (it has other users). The plan of record is mnem-archivist `docs/post-quantum-plan.md`.
