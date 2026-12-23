# Calls authorised by a bound key (runtime 110)

**Status:** `dispatch_as` is built in `templates/solochain/pallets/pq-keys` and wired into the
solochain runtime; spec 110 in `chains/metarium.toml`. So is the per-account `pq_only` flag
(decision 8), off for every account. Nothing is on a live chain until that chain's own upgrade, on its operator's word.

Runtime 109 lets an account bind an ML-DSA-87 key to its address ([pq-keys.md](pq-keys.md)). Runtime
110 lets the account use that key: a transaction carries the account's own signature **and** the
bound key's. Plain signed transactions are unchanged.

## How it works

`PqKeys::dispatch_as(account, nonce, call, pk, owner_signature, signature)`, call index 13.4, sent as a
**general** transaction (extrinsic format 5, no signature envelope). A transaction extension,
`AuthorizeBoundKey`, checks both signatures and then sets the origin to `Signed(account)`. Everything
after it in the pipeline sees an ordinary signed transaction. `dispatch_as` dispatches `call` with that
origin and returns `call`'s own result.

Both keys sign the same statement (ML-DSA with context `metarium/pq-keys/v1`):

```text
payload_hash = blake2_256( call ++ extra ++ additional_signed )
statement    = SCALE( b"dispatch_as", genesis, account, epoch, nonce, blake2_256(pk), payload_hash )

extra             = era ++ compact(nonce) ++ compact(tip) ++ metadata_mode
additional_signed = spec_version ++ tx_version ++ genesis ++ era_block_hash ++ option(metadata_hash)
```

`nonce` is the transaction's nonce, stated twice (decision 4). `payload_hash` covers exactly the bytes a plain signed transaction with that inner call would sign, so a
client reuses the encoder it has. It is always hashed, whatever its length. The transaction is:

```text
compact(len) ++ 0x45 ++ 0x00 ++ extra ++ 13 ++ 04 ++ account ++ u32(nonce) ++ call ++ vec(pk) ++ owner_signature ++ vec(signature)
```

(`0x45`: general, format 5. `0x00`: extension version. `owner_signature` is a `MultiSignature`, over the
statement or over `<Bytes>statement</Bytes>`.)

## Decisions

Each has a recommendation, and that is what is built.

**1. A transaction extension of our own, not `#[pallet::authorize]`.** The first sketch used
`frame_system::AuthorizeCall`. It only has a *validate* step and hands on an `Authorized` origin with no
signer, so `CheckNonce` and `ChargeTransactionPayment` skip the transaction. The pallet would then have to
repeat the nonce, era, version, metadata-hash, fee and tip logic inside the call, where an error rolls all
of it back, the nonce included. `AuthorizeBoundKey` runs in the same place with a *prepare* step and a
signer, so the standard extensions do all of that. `pq_only` needs an extension in any case, because
`AuthorizeCall` does not act on transactions that are already signed.
It encodes to zero bytes, in the transaction and in the signed payload, so existing signers
produce the same bytes as before and `transaction_version` stays 1.

**2. The public key travels in each call.** The chain keeps only its hash, as in 109. This needs no
migration, no deposit and no extra step for accounts already bound. The cost is 2,592 bytes per call:
about 7.4 KB in all, against about 4.8 KB with a stored key. A block's limit is the verification weight, not
the bytes. A stored-key variant can be added later as another call.

**3. Weight and priority.** The verification is charged as the extension's weight, on `dispatch_as` only:
one owner check, one ML-DSA check, and hashing per payload byte. `CheckWeight` counts it and the fee
includes it. Priority is the usual one: the tip, scaled by weight and length. The bound key earns none.

**4. Validation before payment.** The pool validates before anyone has paid, so the checks run cheapest
first: that the account exists, the nonce, the key's hash, the account's own signature (a host function),
and ML-DSA only after all of them pass. The nonce is therefore an argument of the call too, because an extension cannot read
another's data: a statement that was already used is refused on one storage read. `CheckNonce` alone
decides which nonce is right; clients set both to the same value. The cost
of one check is to be measured on reference hardware.

**5. Nonce, replay and pool tag: the account's own.** `CheckNonce` applies as for any signed
transaction, with the same `(account, nonce)` tag, so a plain and a hybrid transaction with one nonce are
alternatives and only one can be included. The nonce is spent in *prepare*, so a failing call cannot be
replayed. `dispatch_as` does not move the binding's epoch, but the statement names it: `rotate` and
`revoke` invalidate anything signed before them. Genesis, spec version and era are covered, as in a plain
transaction. The extension version byte is not signed, so any value but 0 is refused. As for plain
transactions, an account that is emptied and removed starts again at nonce 0, and an immortal transaction
from before could then be sent again: clients should use a mortal era.

**6. Fees.** The account pays the standard fee (length, weight, tip). `call`'s class, actual weight and
`Pays` pass through, so `sudo` stays free through `dispatch_as`.

**7. Only as the outermost call.** `AuthorizeBoundKey` records the authorised account, `dispatch_as`
takes the record, and it is cleared after the transaction. Reached any other way (inside `sudo_as`, a
multisig, another `dispatch_as`), it fails with `NotAuthorized`. A `DispatchedAs` event therefore
means that both keys signed (only Root, by writing storage, could make one otherwise). In a plain signed
transaction it is refused by the pool.

**8. `pq_only`** (`set_pq_only`, call 13.5; off for every account):

- `set_pq_only(on)` works only inside a `dispatch_as` of the same account, both ways. Turning it
  on therefore proves that the key and the client work before anything depends on them.
- `AuthorizeBoundKey` then refuses the account's plain signed transactions in the pool and in blocks. Every other
  transaction pays for two more storage reads.
- **Sudo:** a `pq_only` sudo account sends `dispatch_as(sudo(call))`. Root is above the flag: `sudo_as`
  still dispatches as any account.
- **Multisig:** a multisig account sends no transactions and cannot bind. Each member sets its own flag and
  then approves through `dispatch_as`.
- **Proxies:** the runtime has no proxy pallet. Adding one needs a decision here first.
- **Nested calls** are held to the outer transaction's rule.
- **Pre-signed NFT calls** carry a signature that is not a transaction's, so a call filter refuses
  them when the signer is `pq_only`. Root's calls are not filtered.
- **Earlier acts stand:** what the account agreed to before the flag was set still counts: a multisig approval,
  and for NFTs an approved delegate, an attribute approval, a price, a swap or a team role. Others can act on
  those with plain signatures, so clear the ones not wanted when setting the flag.
- **`revoke`** is refused while the flag is on, since it would leave the account with no way to sign.
  `rotate` works.

**9. A lost bound key.** There is no recovery call, for anyone. While the account is not `pq_only`, its own
key still signs everything, but the binding stays, since `rotate` and `revoke` need the lost key.
If it is `pq_only`, it cannot send transactions. Back the key up and test the backup before setting the flag.

**10. Rollback.** A runtime upgrade is undone only by another one: 109's code with a higher
`spec_version`. All storage added here is additive and 109's code ignores it. After such a step
`dispatch_as` no longer exists and `pq_only` is **not enforced**, so plain signatures work again for every
account. The flag applies again after a later upgrade, to any flagged account that has a bound key at that
point. A `bind` made under 110 starts with the flag off.

**11. What later changes must keep.** The runtime's tests pin these, so breaking one is a decision:

- an extension placed before `AuthorizeBoundKey` carries no data (it would not be signed), and one that reads
  the signer comes after it;
- an extension that sets a signer comes before it. If a later one sets a
  system signer, blocks still refuse a `pq_only` account, but the pool would not;
- every call of the runtime is on a reviewed list. A new one that acts for an account other than its caller
  (a proxy, a relayed or pre-signed call) needs a rule for `pq_only` accounts first;
- pallet indices 16, 24, 44 and 60 stay unused: a short plain transaction for one of them would begin like a
  statement signed for this pallet.

## Not covered

- **Slower machines.** The signature check on a small call took about 3 ms in Wasm, in the slowest run on six
  4-vCPU cloud machines (2.2 GHz), and 5.7 ms is charged. Machines of the same type differed by about 30%.
  Validators on slower machines should measure again. On three of these machines `pallet_balances` took 2 to 4 times
  its published weights, which this runtime uses unchanged; the published figures come from a faster machine and a
  different build.
- **Ledger** devices are untested. The owner's signature here is over a message, not a transaction.
- **Wallets** need support for format 5 general transactions and ML-DSA.
- Refusing plain signatures for every account, and consensus keys: see [pq-keys.md](pq-keys.md).

## Clients

1. Encode the inner call.
2. Build `extra` and `additional_signed` as for a plain transaction. Read the nonce with
   `system_accountNextIndex`.
3. Use a mortal era. Read `PqKeys.Epochs[account]` and check `PqKeys.Bindings[account].pk_hash`.
4. Sign the statement with both keys, assemble, and send with `author_submitExtrinsic`.

Pool refusals: `Payment` the account does not exist (or cannot pay); `Stale` a used nonce; `Custom(110)` no bound key; `Custom(111)` not the bound key; `BadProof` either signature;
`BadSigner` a `dispatch_as` in a plain signed transaction;
`Custom(112)` a plain signed transaction of a `pq_only` account.
