# Maintenance Record Timestamping (`contracts/timestamping`)

> **Last updated:** 2026-12-22 · **Doc version:** 0.1.0

On-chain timestamps only reflect when a transaction was submitted, and whoever
controls the submitting account can choose that moment. The timestamping
contract accepts a creation time only when a **registered timestamp authority
(TSA)** has signed it. Records can then be shown to have existed at a given time,
and that proof stays valid across renewals and authority rotation.

## Trust model

- The admin registers TSA **Ed25519** public keys with a validity window
  (`add_authority`). Keys can be extended (`renew_authority`), revoked
  (`revoke_authority`), and reinstated after a revocation (`reactivate_authority`, see
  [Key reinstatement policy](#key-reinstatement-policy)). Every change is emitted as an event, and the latest changes
  are kept in `get_authority_history`.
- A TSA is trusted to sign the time it is given. The contract verifies the signature
  and does not check the clock.
- Ed25519 is used because Soroban verifies it natively. RFC 3161 tokens use CMS/ASN.1
  with RSA or ECDSA, which is too expensive to verify on-chain.

For the step-by-step key rotation procedure (call order, existing-record
checks, and rollback), see the
[TSA key rotation runbook](runbooks/tsa-key-rotation.md).

## Integrating an external TSA

The contract cannot call out to a TSA, so an off-chain **relayer** does the work:

1. Obtain a timestamp for the record. If the TSA issues RFC 3161 tokens, verify the
   token off-chain and run a signing proxy that produces the Ed25519 attestation
   below. The authority key is the proxy's public key, which the admin registers.
2. Submit the attestation with `submit_timestamp`.
3. Before expiry, obtain a newer attestation and call `renew_timestamp`.

Attestation messages are exact byte strings (all integers big-endian):

| Operation | Signed message |
|-----------|----------------|
| Creation | `"MAINSTAY-TSA-CREATE-V1" ‖ record_id (u64) ‖ record_hash (32 B) ‖ timestamp (u64)` |
| Renewal  | `"MAINSTAY-TSA-RENEW-V1"  ‖ record_id (u64) ‖ record_hash (32 B) ‖ timestamp (u64)` |

The separate domain tags stop a creation attestation from being replayed as a renewal.

## Guarantees

- **Creation time.** `get_timestamped_record` returns `created_at`, which the TSA
  signed. Anyone can check the signature with `verify_timestamp_signature`.
- **Clock bound.** A TSA attestation may not be more than `MAX_CLOCK_SKEW_SECS`
  (300 s) ahead of the ledger clock. Backdating is limited only by the TSA's
  honesty and the revocation policy below.
- **Expiry and renewal.** A timestamp is valid for `record_validity` (default 5 years,
  configurable from 1 to 20 years). After that, `is_timestamp_valid` is false until a
  renewal extends it. A renewal must have a time later than `last_timestamp`.
- **Renewing authority.** A record can be renewed only by the authority that created it.
  A renewal signed by any other authority is rejected with `AuthorityMismatch`, even if
  that authority is trusted. Otherwise the stored renewal would fail
  `verify_timestamp_signature`.
- **Authority rotation.** An authority's validity window (`valid_until`) limits the
  times it may attest to. Renewals are rejected once the window ends. A renewal of
  the window may extend it at most `get_max_authority_term` (default 10 years, configurable
  from 1 to 20 years with `set_max_authority_term`) past the ledger time of the renewal.
  Longer renewals fail with `AuthorityTermTooLong`.
- **Renewal history.** Every accepted renewal is kept with the authority that signed it and
  the ledger time it was accepted. `get_renewal_history` returns them oldest first, so the
  full chain of attestations can be shown, not only the latest one. Each record keeps up to
  `MAX_RENEWALS_PER_RECORD` (100) renewals.
- **Record hash.** An all-zero `record_hash` is rejected with `InvalidRecordHash`.
- **Revocation.** `revoke_authority` takes an `effective_from` time, which may be in the
  past. Timestamps at or after it become invalid, and the authority cannot attest to any
  time at or after it. Attestations to earlier times, including back-dated ones submitted
  after the revocation, are still accepted. Use a backdated `effective_from` when a key is known to have been compromised
  from some earlier point.
- **Renewing records under a revoked authority.** One rule governs both
  `is_timestamp_valid` and `renew_timestamp`: a record is valid while its latest
  timestamp is before `revoked_at`, and a renewal is accepted only if its time is
  before `revoked_at`. A record created before a revocation can therefore be renewed,
  and it stays valid as long as the renewal is also before the revocation. A renewal at
  or after `revoked_at` fails with `AuthorityRevoked`, and so does a record whose
  latest timestamp is already at or after it, since that record is already invalid.

## Key reinstatement policy

A revoked key cannot be re-added with `add_authority` (it returns
`AuthorityAlreadyExists`). The admin can reinstate it with `reactivate_authority(key,
valid_until)` instead. This is for a key that was revoked in error or was repaired after a
compromise, or for a key being rotated back into use.

- **Only revoked keys.** `reactivate_authority` returns `AuthorityNotRevoked` for an
  authority that is not revoked. It needs `valid_until` to be in the future.
- **The revoked period stays closed.** When a key is reinstated, the period from its
  `revoked_at` up to the reinstatement moment is kept as a closed window. Timestamps
  inside that window stay invalid, so reinstating a compromised key cannot revive times
  it signed while compromised. Records already invalidated by the revocation remain invalid.
- **Other times are accepted again.** After reinstatement the key can attest to times
  before its `revoked_at` (outside the closed window) and to times at or after the
  reinstatement moment, within its new `valid_until`.
- **History.** Each reinstatement is recorded in `get_authority_history` with the action
  `reinstate`, and emits a `TSA_RST` event.

**Runbook (key rotation).** Before reinstating a key, confirm it is clean. Check that the key
is no longer held by an attacker and that the signing proxy has been rebuilt. Set
`revoked_at` to the earliest time the key might have been compromised when revoking, so that
the closed window covers that span. Then call `reactivate_authority` with a new `valid_until`.
If the key cannot be trusted at all, register a new key with `add_authority` instead.

## Storage lifetime

Soroban archives a storage entry once its TTL runs out, so each entry type has its own
lifetime. Every write extends the TTL of the entries it touches.

| Entry | Written by | Lifetime |
|-------|-----------|----------|
| Instance config (admin, `RecordValidity`, grace period) | every state-changing call | Extended to the largest TTL the network allows. |
| Authority | `add_authority`, `renew_authority`, `revoke_authority`, and `submit_timestamp` / `renew_timestamp` when they use it | Extended to the largest TTL the network allows. |
| Authority history | every authority change | Extended to the largest TTL the network allows. |
| Record | `submit_timestamp`, `renew_timestamp` | Until `expires_at` + grace period. |
| Pruned tombstone | `prune_record` | Largest TTL the network allows. |

- **Network cap.** Each extension requests at most `MAX_ENTRY_TTL_LEDGERS` ledgers, and
  the network clamps it to its own maximum. An entry that is never written and never
  refreshed still lapses after that maximum. A record with a five-year validity
  therefore needs `refresh_record_ttl` at least once per network maximum (about one year
  at the default ceiling) until it becomes prunable.
- **Refresh.** `refresh_record_ttl(record_id)` and `refresh_authority_ttl(key)` extend
  an entry without changing it. Anyone may call them. Use them to keep long-lived
  records and rarely used keys readable.
- **Grace period.** Records remain readable for `get_prune_grace()` seconds after they
  expire (default 1 year, admin-set between 30 days and the maximum validity). They
  cannot be renewed during that time.
- **Pruning.** Once `expires_at` + grace has passed, anyone may call `prune_record`.
  It removes the record and stores a tombstone, so the same `record_id` cannot be
  attested again. Pruned records no longer verify, so their id is retired permanently.
- **Authority history.** Stays in storage with the same lifetime as authorities. It is
  still capped at `MAX_HISTORY_ENTRIES`.

## Limits

- The TSA's honesty and key security are the root of trust. A compromised key can
  sign any time up to its revocation point, so revoke promptly and choose
  `effective_from` carefully.
- Invalid signatures never trap. `submit_timestamp` and `renew_timestamp` return
  `InvalidSignature`, and `verify_timestamp_signature` returns `false` for a stored
  record whose signature no longer verifies. Signatures are checked in software
  because the host `ed25519_verify` aborts instead of returning a result.
- **Storage TTL.** The record validity lives in instance storage. The contract extends its TTL on
  admin writes and on each submission or renewal. If it still lapses, submissions fail with
  `RecordValidityMissing` instead of using the default. Authority and record entries are
  persistent. This contract does not extend their TTL, so operators must keep them alive
  through the Stellar network's rent or restore process.
- Authority history in contract state is capped at `MAX_HISTORY_ENTRIES` (200). When it is
  full, the oldest entry is dropped, so `add_authority`, `renew_authority` and
  `revoke_authority` always succeed and an emergency revocation is never blocked by history
  growth. The complete audit trail is the contract event stream (`TSA_ADD`, `TSA_REN`,
  `TSA_REV`). Archive those events off-chain if the full history must be kept.
- A record can be renewed at most `MAX_RENEWALS_PER_RECORD` (100) times.

## Errors

See [error-reference.md](error-reference.md#timestamping).
