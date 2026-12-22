# Runbook: Timestamping Authority (TSA) Key Rotation

> **Last updated:** 2026-12-22 · **Doc version:** 0.1.0

This runbook is the operator procedure for rotating an Ed25519 timestamp
authority (TSA) key in the `contracts/timestamping` contract
(`add_authority`, `renew_authority`, `revoke_authority`, and
`reactivate_authority`). It states the order to perform the calls, the checks
to run before and after each step, and how existing records are affected.

Related references:
[timestamping contract reference](../timestamping.md) ·
[timestamping errors](../error-reference.md#timestamping) ·
[access control](../access-control.md)

> **Scope.** This runbook covers the standalone `timestamping` contract, whose
> authorities are identified by a 32-byte Ed25519 public key. The `lifecycle`
> contract has a separate, numeric-ID timestamp authority registry; see
> [Related: lifecycle timestamp authorities](#8-related-lifecycle-timestamp-authorities).

---

## 1. What the contract enforces

Read this before choosing an order. Rotation goes wrong when the operator
assumes a new key can take over records created by the old key, or revokes a key
while a record's timestamp is at or after the revocation time.

### Authority lifecycle

| Function | Admin only | Behaviour |
|----------|------------|-----------|
| `add_authority(admin, key, valid_until)` | Yes | Registers a new key. `valid_until` must be in the future (`InvalidAuthorityValidity`). A key that has ever been registered cannot be added again, even after revocation (`AuthorityAlreadyExists`). Records `added_at = ledger time`, `revoked_at = None`, history action `added`, event `TSA_ADD`. |
| `renew_authority(admin, key, valid_until)` | Yes | Extends (or resets) `valid_until` on an **active** key. Rejected for a revoked key (`AuthorityRevoked`), for `valid_until <= now` (`InvalidAuthorityValidity`), and for `valid_until > now + get_max_authority_term()` (`AuthorityTermTooLong`). History action `renewed`, event `TSA_REN`. |
| `revoke_authority(admin, key, effective_from)` | Yes | Revokes a key from `effective_from`. `effective_from` may be in the past (backdated) but not in the future (`InvalidRevocationTime`). Revoking an already-revoked key fails with `AuthorityRevoked`. History action `revoked`, event `TSA_REV`. `valid_until` is left unchanged. |
| `reactivate_authority(admin, key, valid_until)` | Yes | Reinstates a **revoked** key (`AuthorityNotRevoked` otherwise). The period `[old revoked_at, reinstatement ledger time)` is stored as a closed revoked window and stays invalid forever. History action `reinstate`, event `TSA_RST`. |

`get_authority(key)` returns `{ key, added_at, valid_until, revoked_at }`.
`get_authority_history()` returns up to `MAX_HISTORY_ENTRIES` (200) changes,
oldest first; when full, the oldest entry is dropped. The contract events
(`TSA_ADD`, `TSA_REN`, `TSA_REV`, `TSA_RST`) are the complete audit trail, so
export them off-chain before a large rotation.

`get_max_authority_term()` defaults to 10 years (configurable by the admin from
1 to 20 years with `set_max_authority_term`). Pick every new `valid_until` at
most `ledger_now + get_max_authority_term()` so a later `renew_authority` call
remains possible.

### Record rules that determine the rotation order

- A timestamp (creation or renewal) is accepted only when its signed
  `timestamp` is:
  - not inside a revoked window — for a revoked key that means
    `timestamp < revoked_at`; inside any closed reinstatement window it is
    rejected with `AuthorityRevoked`;
  - `<= valid_until` (`AuthorityExpired`);
  - `<= ledger_now + MAX_CLOCK_SKEW_SECS` (300 s) (`FutureTimestamp`).
- **A record can only be renewed by the authority that created it.**
  `renew_timestamp` rejects any other key with `AuthorityMismatch`. A new TSA
  key cannot take over, refresh, or extend an existing record. This is the most
  important constraint for rotation.
- `is_timestamp_valid(record_id)` is `true` while
  `ledger_now < expires_at` **and** the record's `last_timestamp` is not in the
  authority's revoked window. It does **not** re-check `valid_until`, so a
  record attested while its authority was valid remains valid after that
  authority's `valid_until` passes. Expiry of `valid_until` only prevents new
  attestations or renewals with a timestamp after it.
- A renewal is accepted only if the record has not expired (`ledger_now <
  expires_at`), `timestamp > last_timestamp` (`StaleRenewal`), the record has
  fewer than `MAX_RENEWALS_PER_RECORD` (100) renewals, and the signature
  verifies. It sets `expires_at = timestamp + get_record_validity()` (default
  5 years, configurable 1–20 years).
- **Revocation is timestamp-based.** Timestamps at or after `effective_from`
  become invalid and cannot be accepted; timestamps before `effective_from`
  remain valid, and the contract still accepts backdated attestations for times
  before `effective_from` even after the key is revoked. A compromised key can
  therefore still produce attestations dated before `effective_from`; choose a
  backdated `effective_from` that is as early as the evidence supports.
- **Reinstatement does not revive the revoked period.** Records whose
  `last_timestamp` falls in `[revoked_at, reinstatement)` stay invalid after
  `reactivate_authority`.
- **Clock skew matters.** Attestations may carry a timestamp up to 300 seconds
  ahead of the ledger clock. Because a record is invalidated when
  `last_timestamp >= effective_from`, a record attested in that forward-skew
  window would be invalidated by a revocation at `ledger_now`. The pre-revocation
  check below waits until ledger time has strictly passed every old-key
  `last_timestamp` you intend to preserve.

### Consequence: correct order for a planned rotation

1. **Add the new key first.** New records can be created with the new key while
   the old key is still active. Both keys may be valid at the same time.
2. **Renew existing old-key records before revoking the old key, if they need
   to stay renewable.** Because the new key cannot renew them
   (`AuthorityMismatch`), a record created by the old key can only be renewed
   by the old key, and only with a timestamp before `revoked_at`. If its
   current `expires_at` is acceptable, no renewal is needed — it stays valid
   until then as long as `last_timestamp < effective_from`.
3. **Revoke the old key last**, with `effective_from` strictly after every
   old-key record timestamp you intend to keep valid, and at or before the
   current ledger time.

---

## 2. Prerequisites and variables

You need:

- the timestamping contract ID and target network (`mainnet`, `testnet`, or a
  local network);
- the admin identity; its address is the contract admin. The timestamping
  contract has no public `get_admin` view — confirm the address from the
  deployment record and secret manager before starting;
- a relayer / signing-proxy operator who can switch the off-chain signer and
  produce Ed25519 attestations;
- access to the off-chain event indexer to enumerate record IDs (the contract
  does not expose a list-all-records function);
- a change ticket (or an incident ticket for an emergency rotation) to record
  outputs from every check.

Set these variables once. Replace the placeholders with real values.

```bash
export TSA_CONTRACT="<timestamping contract id>"
export NETWORK="<mainnet|testnet|local>"
export ADMIN_IDENTITY="<stellar CLI identity name>"

# 32-byte ed25519 public keys, 64 hex characters.
export OLD_KEY="<old TSA public key hex>"
export NEW_KEY="<new TSA public key hex>"

export ADMIN_ADDRESS="$(stellar keys address "$ADMIN_IDENTITY")"
```

**Ledger time.** All `valid_until`, `effective_from`, and timestamp checks use
Stellar ledger time, not the workstation clock. Read the current ledger close
time from your Soroban RPC provider or explorer and set it as a Unix timestamp
in seconds before each step that needs it:

```bash
export NOW="<current Stellar ledger Unix time>"
```

Getters are safe to call at any time:

```bash
tsa() {
  stellar contract invoke \
    --id "$TSA_CONTRACT" \
    --network "$NETWORK" \
    -- "$@"
}

# Admin-only writes add `--source "$ADMIN_IDENTITY"` as shown in each step.
```

---

## 3. Step 0 — Pre-flight checks (before any write)

### Before you start (baseline)

- [ ] **Contract, network, admin identity.** Confirm `TSA_CONTRACT` and
  `NETWORK` match the deployment record, and that `ADMIN_ADDRESS` is the admin
  recorded for that deployment. The admin key must be funded and available in a
  signer. A wrong admin will fail every write with `UnauthorizedAdmin`.

- [ ] **Protocol parameters.** Read the limits that bound this rotation:

  ```bash
  tsa get_max_authority_term
  tsa get_record_validity
  tsa get_prune_grace
  ```

  Compute a target validity end:

  ```bash
  export MAX_TERM="<output of get_max_authority_term>"
  export NEW_VALID_UNTIL=$(( NOW + MAX_TERM ))   # must be > NOW and <= NOW + MAX_TERM
  ```

- [ ] **Old authority state.** Confirm the old key is active and note its
  validity limit:

  ```bash
  tsa get_authority --key "$OLD_KEY"
  ```

  Expected: `revoked_at` is absent/`None`, `valid_until` is greater than the
  timestamps you plan to issue or renew, and `added_at` matches the recorded
  registration. If `revoked_at` is already set, stop — the key is already
  revoked; use [Reinstatement](#6-rollback-and-reinstatement) or register a new
  key instead.

- [ ] **New key readiness.** Generate the new Ed25519 key pair through the
  approved key-management process (32-byte public key). Prove the signer holds
  the private key by verifying a test signature off-chain. Confirm the key is
  not already registered:

  ```bash
  tsa get_authority --key "$NEW_KEY"
  ```

  Expected: `AuthorityNotFound`. A key that was ever registered — including a
  revoked one — cannot be added again; pick another key (or reactivate the
  revoked one if that is the intent). Back up the new key in the secret
  manager before registration.

- [ ] **Audit trail snapshot.** Read and export the current history. Contract
  history is capped at 200 entries; the event stream is the permanent record.

  ```bash
  tsa get_authority_history
  ```

  Archive events for `TSA_ADD`, `TSA_REN`, `TSA_REV`, `TSA_RST` from the
  indexer/ledger for the old key and keep the export with the change ticket.

- [ ] **Existing-record baseline.** Obtain every record ID owned by the old key
  from the event indexer/off-chain database (the contract has no enumeration
  function). For each record, record all of the following in the ticket:

  ```bash
  tsa get_timestamped_record --record_id "$RECORD_ID"
  tsa get_renewal_history --record_id "$RECORD_ID"
  tsa verify_timestamp_signature --record_id "$RECORD_ID"
  tsa is_timestamp_valid --record_id "$RECORD_ID"
  ```

  From the output, build a table with `record_id`, `authority` (must equal
  `OLD_KEY` for old-key records), `last_timestamp`, `expires_at`,
  `renewal_count`, `is_timestamp_valid`, and `verify_timestamp_signature`.
  Flag:
  - records whose `expires_at` is soon and that must stay renewable (they need
    a renewal with the old key in Step 3 before revocation);
  - records with `renewal_count` at or near 100 (no more renewals possible);
  - records with `last_timestamp` at or above the current ledger time (clock
    skew; they delay the safe revocation time in Step 4);
  - any record that is already invalid or fails signature verification
    (investigate before rotation).

- [ ] **Operational readiness.** The relayer/proxy configuration for the new
  key is prepared (not yet live), monitoring is watching authority changes and
  record validity, and the rollback path in
  [Section 6](#6-rollback-and-reinstatement) is understood.

### Exit criteria

All checks above pass; the baseline record table and history export are attached
to the ticket; `NOW`, `MAX_TERM`, and `NEW_VALID_UNTIL` are set. If the key is
suspected compromised, stop here and follow
[Emergency rotation](#5-emergency-rotation-compromised-key) instead — revoke
first, do not add keys first.

---

## 4. Planned rotation procedure

### Step 1 — Register the new authority (`add_authority`)

#### Checks before

- [ ] Re-read Step 0's new-key check: `get_authority(NEW_KEY)` returns
  `AuthorityNotFound`.
- [ ] `NEW_VALID_UNTIL > NOW` and `NEW_VALID_UNTIL <= NOW + MAX_TERM`.
- [ ] `ADMIN_ADDRESS` is the admin and the signer is available.
- [ ] No revocation of the old key is being sent in this step; the old key
  stays active.

#### Command

Simulate first (`--send=no` does not submit the transaction):

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" --send=no \
  -- add_authority \
  --admin "$ADMIN_ADDRESS" --key "$NEW_KEY" --valid_until "$NEW_VALID_UNTIL"
```

If simulation succeeds, send it:

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" \
  -- add_authority \
  --admin "$ADMIN_ADDRESS" --key "$NEW_KEY" --valid_until "$NEW_VALID_UNTIL"
```

#### Checks after

- [ ] `get_authority(NEW_KEY)` returns `added_at` equal to the ledger time of
  the transaction, `valid_until == NEW_VALID_UNTIL`, and `revoked_at` unset.
- [ ] `get_authority_history` ends with an event whose `key` is `NEW_KEY`,
  `action` is `added`, and `valid_until` is `NEW_VALID_UNTIL`.
- [ ] The transaction events contain `TSA_ADD` for `NEW_KEY`.
- [ ] `get_authority(OLD_KEY)` is unchanged (still active, same `valid_until`).
- [ ] Existing records are unchanged: `is_timestamp_valid` and
  `verify_timestamp_signature` results match the Step 0 baseline.

If `add_authority` fails: `AuthorityAlreadyExists` means the key was registered
before (use a fresh key, or `reactivate_authority` if it is revoked);
`InvalidAuthorityValidity` means `NEW_VALID_UNTIL <= NOW` (recompute using the
current ledger time); `UnauthorizedAdmin` means the identity is not the admin.

---

### Step 2 — Switch the relayer/signing proxy to the new key

The new key is now active. This step moves new attestation traffic to it while
the old key remains active for existing records.

#### Checks before

- [ ] Step 1 after-checks all passed.
- [ ] Back up the current relayer/proxy configuration and record its version.
- [ ] The proxy can load `NEW_KEY` and sign a test message that verifies
  against `NEW_KEY` under the contract's message format
  (`MAINSTAY-TSA-CREATE-V1 || record_id (u64 BE) || record_hash (32 B) || timestamp (u64 BE)`).
- [ ] A fresh, unused canary `record_id` is chosen for a test submission.
- [ ] The proxy no longer signs new records with `OLD_KEY` (keep `OLD_KEY`
  available only for planned renewals in Step 3).

#### Action

Deploy the new proxy configuration and update the relayer's active key. Submit
one canary record with the new key, using `submit_timestamp(record_id,
record_hash, timestamp, NEW_KEY, signature)`. Use a non-zero 32-byte hash and a
timestamp `<= ledger_now + 300`.

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$RELAYER_IDENTITY" \
  -- submit_timestamp \
  --record_id "$CANARY_RECORD_ID" --record_hash "$CANARY_HASH" \
  --timestamp "$CANARY_TIMESTAMP" --authority "$NEW_KEY" --signature "$CANARY_SIG"
```

#### Checks after

- [ ] `get_timestamped_record(CANARY_RECORD_ID)` shows `authority == NEW_KEY`,
  `created_at == CANARY_TIMESTAMP`, and `expires_at == created_at + get_record_validity()`.
- [ ] `verify_timestamp_signature(CANARY_RECORD_ID)` is `true` and
  `is_timestamp_valid(CANARY_RECORD_ID)` is `true`.
- [ ] The `TS_NEW` event exists for the canary record.
- [ ] Proxy metrics/logs show no `OLD_KEY` signatures for new records; new
  traffic is succeeding with `NEW_KEY`.
- [ ] `get_authority(OLD_KEY)` is still active and unchanged; old-key records
  are still valid per the baseline.

---

### Step 3 — Handle existing records created under the old key (before revocation)

Do this **before** revoking the old key.

#### Decision

- **No renewal needed:** if a record's current `expires_at` is acceptable, do
  nothing. It remains valid until `expires_at` after revocation provided its
  `last_timestamp < effective_from`. It cannot be renewed by the new key
  (`AuthorityMismatch`).
- **Renewal needed:** if the record must remain valid past its current
  `expires_at`, renew it now with `OLD_KEY`. The renewal `timestamp` (`T`) must
  satisfy:
  - `T > record.last_timestamp` (`StaleRenewal` otherwise);
  - `T < EFFECTIVE_FROM` (the revocation time you will use in Step 4 —
    otherwise the renewal timestamp is at or after `revoked_at` and the record
    becomes invalid);
  - `T <= get_authority(OLD_KEY).valid_until` (`AuthorityExpired` otherwise);
  - `T <= ledger_now + 300` (`FutureTimestamp` otherwise);
  - `ledger_now < record.expires_at` (`RecordExpired` otherwise);
  - `record.renewal_count < 100` (`RenewalLimitReached` otherwise).
  The renewal sets `expires_at = T + get_record_validity()`. Because `T` cannot
  include a future revocation time, renew with `T` at the current ledger time
  and then wait for ledger time to move past `T` before Step 4.
- If a record is already expired, it cannot be renewed; leave it for the
  post-revocation validity report.

#### Checks before (per record)

- [ ] `get_timestamped_record(record_id)` shows `authority == OLD_KEY`,
  `ledger_now < expires_at`, `renewal_count < 100`, and the chosen `T` is
  strictly greater than `last_timestamp`.
- [ ] `get_authority(OLD_KEY).revoked_at` is unset and `T <= valid_until`.
- [ ] The relayer/old signer has produced a valid Ed25519 signature over
  `MAINSTAY-TSA-RENEW-V1 || record_id (u64 BE) || record_hash (32 B) || T (u64 BE)`.
- [ ] `T <= ledger_now + 300`.

#### Command (per record)

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$RELAYER_IDENTITY" \
  -- renew_timestamp \
  --record_id "$RECORD_ID" --timestamp "$T" \
  --authority "$OLD_KEY" --signature "$RENEWAL_SIG"
```

#### Checks after (per record)

- [ ] `get_timestamped_record(record_id)` shows `last_timestamp == T`,
  `expires_at == T + get_record_validity()`, and `renewal_count` incremented by
  one.
- [ ] `get_renewal_history(record_id)` contains a new entry with `authority ==
  OLD_KEY`, `timestamp == T`, and `recorded_at` equal to the ledger time.
- [ ] `verify_timestamp_signature(record_id)` is `true` and
  `is_timestamp_valid(record_id)` is `true`.
- [ ] The transaction emits `TS_REN` for the record.
- [ ] Record `MAX_OLD_TIMESTAMP` as the maximum `last_timestamp` across all
  old-key records (including records you did not renew). Step 4 requires
  `EFFECTIVE_FROM > MAX_OLD_TIMESTAMP`.

If a renewal fails with `AuthorityMismatch`, the record belongs to a different
authority; do not retry with `NEW_KEY` — check the record's `authority` field.

---

### Step 4 — Stop the old key and revoke the old authority (`revoke_authority`)

#### Checks before

- [ ] **Old key is no longer issuing.** Relayer/proxy configuration and logs
  confirm `OLD_KEY` is disabled for new attestations; wait for any in-flight
  old-key transactions to settle and confirm no new `TS_NEW`/`TS_REN` records
  appear with `authority == OLD_KEY`.
- [ ] **Ledger time has passed every old-key timestamp you intend to keep.**
  Re-query each old-key record and refresh `NOW` from the network. Require:

  ```text
  NOW > record.last_timestamp   for every old-key record that must stay valid
  ```

  This includes forward-skewed attestations (accepted up to 300 s ahead of the
  ledger clock when they were submitted); if any `last_timestamp >= NOW`, wait
  until the ledger time is strictly greater and re-check. If you must revoke
  immediately (e.g. compromise), list every record with
  `last_timestamp >= EFFECTIVE_FROM` as expected-invalid before sending.
- [ ] **Choose `EFFECTIVE_FROM`:**
  - *Planned rotation:* the current ledger time `NOW`. It must be `<= NOW`
    (future values fail with `InvalidRevocationTime`) and strictly greater than
    every old-key `last_timestamp` you want to preserve.
  - *Compromise:* the earliest time the key may have been compromised, which
    may be backdated (`<= NOW`). Earlier values invalidate more records; later
    values preserve more records but widen the window of trusted forgeries.
- [ ] **Simulate** the revocation and confirm it would succeed:

  ```bash
  stellar contract invoke \
    --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" --send=no \
    -- revoke_authority \
    --admin "$ADMIN_ADDRESS" --key "$OLD_KEY" --effective_from "$EFFECTIVE_FROM"
  ```

#### Command

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" \
  -- revoke_authority \
  --admin "$ADMIN_ADDRESS" --key "$OLD_KEY" --effective_from "$EFFECTIVE_FROM"
```

#### Checks after

- [ ] `get_authority(OLD_KEY)` shows `revoked_at == EFFECTIVE_FROM`; `added_at`
  and `valid_until` are unchanged.
- [ ] `get_authority_history` ends with an event whose `key` is `OLD_KEY`,
  `action` is `revoked`, and `at` is the revocation ledger time.
- [ ] The transaction events contain `TSA_REV` for `OLD_KEY`.
- [ ] **Record validity sweep.** For every old-key record:
  - `last_timestamp < EFFECTIVE_FROM` and `ledger_now < expires_at` →
    `is_timestamp_valid` is `true`.
  - `last_timestamp >= EFFECTIVE_FROM` or `ledger_now >= expires_at` →
    `is_timestamp_valid` is `false`; match each such record against the
    expected-invalid list from the ticket. Any unexpected invalidation is an
    incident.
  - `verify_timestamp_signature` remains `true` for intact records; revocation
    changes validity, not signature verification.
- [ ] **Negative checks (simulation, no send):**
  - `submit_timestamp` signed by `OLD_KEY` with a timestamp `>= EFFECTIVE_FROM`
    fails with `AuthorityRevoked`.
  - `renew_timestamp` signed by `OLD_KEY` with a timestamp `>= EFFECTIVE_FROM`
    fails with `AuthorityRevoked`.
  - A `renew_timestamp` signed by `NEW_KEY` for an old-key record fails with
    `AuthorityMismatch` (expected; the record remains with the old key).
  - Submissions signed by `NEW_KEY` for new records still succeed.
- [ ] **Backdated-attestation check:** the contract still accepts attestations
  signed by `OLD_KEY` with a timestamp before `EFFECTIVE_FROM`. This is by
  design. For a compromise, monitor for such records and treat them as
  suspicious; a new record with a timestamp before `EFFECTIVE_FROM` is not
  rejected on-chain.
- [ ] Monitoring/alerts show new records using `NEW_KEY` and no new current
  attestations under `OLD_KEY`.

If `revoke_authority` fails: `InvalidRevocationTime` means `EFFECTIVE_FROM >
ledger_now`; refresh `NOW` and retry with a value at or before the current
ledger time. `AuthorityRevoked` means the key is already revoked; read
`get_authority` to find the recorded `revoked_at`.

---

### Step 5 — Close out

#### Checks

- [ ] Run the Step 0 record baseline queries again for all records
  (old-key and new-key). Attach the before/after comparison to the ticket.
- [ ] Confirm `get_authority(NEW_KEY)` is active with the intended
  `valid_until`; `get_authority(OLD_KEY).revoked_at` is set.
- [ ] Export the complete `TSA_ADD`, `TSA_REN`, `TSA_REV`, and `TS_REN`/`TS_NEW`
  event stream for the rotation window and archive it with the ticket (contract
  history is bounded at 200 entries).
- [ ] Record the rotation details in the TSA inventory: old key, new key,
  `valid_until`, `effective_from`, ledger time, admin address, and transaction
  hashes.
- [ ] Retire the old private key from the signer/relayer secret store per key
  management policy. Keep only the audit copy required by policy; it must not
  be usable for signing.
- [ ] Schedule reminders before `NEW_VALID_UNTIL` (renew with `renew_authority`
  while active) and before record `expires_at` values. Keep authority and
  record entries alive with `refresh_authority_ttl(key)` /
  `refresh_record_ttl(record_id)` if a long-lived key or record is rarely
  written.

**Success criteria:** new records are issued by the new key; the old key is
revoked from the chosen effective time; every record still valid before
rotation is either still valid or is on the explicitly approved invalid list;
the event stream and audit trail are archived; events, history, and on-chain
authority state agree.

---

## 5. Emergency rotation (compromised key)

When the old key is suspected or known compromised, revoke **first** and add the
new key immediately after. Do not reuse the planned-rotation order: minimizing
the compromise window matters more than a validation overlap.

### Step E1 — Revoke the compromised key (`revoke_authority`)

#### Checks before

- [ ] Incident is declared and the earliest plausible compromise time is
  agreed (`EFFECTIVE_FROM`, backdated as early as evidence supports, never in
  the future).
- [ ] Snapshot the old authority (`get_authority`, `get_authority_history`) and
  the event stream for the incident record.
- [ ] List records with `last_timestamp >= EFFECTIVE_FROM`: these are expected
  to become invalid. Records attested before `EFFECTIVE_FROM` remain valid.
- [ ] Admin signer is available and is not the compromised TSA key (the TSA key
  cannot administer the contract).

#### Command

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" \
  -- revoke_authority \
  --admin "$ADMIN_ADDRESS" --key "$OLD_KEY" --effective_from "$EFFECTIVE_FROM"
```

#### Checks after

- [ ] `get_authority(OLD_KEY).revoked_at == EFFECTIVE_FROM`; history ends with
  `revoked`; `TSA_REV` event is present.
- [ ] `is_timestamp_valid` is `false` for every record with `last_timestamp >=
  EFFECTIVE_FROM` or already expired; `true` for records with
  `last_timestamp < EFFECTIVE_FROM` and `expires_at > ledger_now`.
- [ ] Attempts to submit or renew with `OLD_KEY` at timestamps `>=
  EFFECTIVE_FROM` fail with `AuthorityRevoked`.
- [ ] **Residual risk accepted and documented:** the contract still accepts
  `OLD_KEY` attestations backdated before `EFFECTIVE_FROM`. Watch the indexer
  for such records and treat them as suspect; on-chain revocation cannot reject
  them.

### Step E2 — Register the replacement key (`add_authority`)

#### Checks before

- [ ] Fresh Ed25519 key generated outside the compromised environment; signer
  proof completed; `get_authority(NEW_KEY)` returns `AuthorityNotFound`;
  `NEW_VALID_UNTIL > NOW` and `<= NOW + get_max_authority_term()`.

#### Command

Run the Step 1 `add_authority` command with `NEW_KEY` and `NEW_VALID_UNTIL`.

#### Checks after

- [ ] `get_authority(NEW_KEY)` is active with the intended `valid_until`;
  history ends with `added`; `TSA_ADD` event present.
- [ ] The old key remains revoked with the same `revoked_at`.

### Step E3 — Switch the relayer to the replacement key

#### Checks before

- [ ] New proxy/signer host is clean (rebuilt or freshly provisioned), loads
  `NEW_KEY` only, and its test signature verifies.
- [ ] A canary record ID is selected; monitoring is watching new submissions.

#### Action and checks after

Run the Step 2 canary submission with `NEW_KEY`.

- [ ] Canary record shows `authority == NEW_KEY`, is valid, and verifies.
- [ ] New production traffic uses `NEW_KEY`; no `OLD_KEY` signer remains
  reachable; errors/alerts reviewed.
- [ ] Step 4's post-revocation checks are repeated for all old-key records and
  the incident record is updated with the invalid list and event export.

### Step E4 — Reinstating a repaired key (optional, only when safe)

Only reinstate a previously revoked key if it was revoked in error, the key was
repaired, or the key is being deliberately rotated back into use. If there is
any doubt about compromise, keep it revoked and continue with the replacement
key.

#### Checks before

- [ ] `get_authority(OLD_KEY).revoked_at` is set.
- [ ] The key pair and signing environment are rebuilt, proof of possession is
  verified, and the earliest possible compromise period is documented.
- [ ] `valid_until > NOW` (choose within `NOW + get_max_authority_term()` so
  future renewals are allowed).
- [ ] The team accepts that records whose `last_timestamp` falls between the old
  `revoked_at` and the reinstatement ledger time stay invalid forever.

#### Command

```bash
stellar contract invoke \
  --id "$TSA_CONTRACT" --network "$NETWORK" --source "$ADMIN_IDENTITY" \
  -- reactivate_authority \
  --admin "$ADMIN_ADDRESS" --key "$OLD_KEY" --valid_until "$REINSTATED_VALID_UNTIL"
```

#### Checks after

- [ ] `get_authority(OLD_KEY)` shows `revoked_at` unset and `valid_until ==
  REINSTATED_VALID_UNTIL`.
- [ ] History ends with `reinstate`; `TSA_RST` event is present.
- [ ] Records with `last_timestamp` in `[previous revoked_at, reinstatement
  ledger time)` are still reported invalid by `is_timestamp_valid`.
- [ ] New attestations with a timestamp at or after reinstatement, and
  attestations before the old `revoked_at`, are accepted; timestamps inside the
  closed window fail with `AuthorityRevoked`.
- [ ] Signer configuration and inventory are updated.

---

## 6. Rollback and reinstatement

| Situation | Recovery | Checks before / after |
|-----------|----------|-----------------------|
| Wrong `valid_until` on an active key | Call `renew_authority(admin, key, corrected_valid_until)` with `now < valid_until <= now + get_max_authority_term()`. It can extend or shorten the window. | Before: key active, value in bounds. After: `get_authority` shows the new `valid_until`; history ends with `renewed`; existing records' validity unchanged. |
| Key revoked by mistake (still trusted) | Call `reactivate_authority(admin, key, valid_until)`. The revocation period stays closed, so records invalidated during it are **not** revived. | Before: key is revoked, new `valid_until` in the future, impact of closed window understood. After: `revoked_at` unset, history ends with `reinstate`, `TSA_RST` event, records in the closed window stay invalid. |
| Key compromised | Do **not** reactivate. Keep it revoked; continue with a new key. | Verify `revoked_at` is set and new key is active. |
| `add_authority` fails with `AuthorityAlreadyExists` | The key was registered before, possibly revoked. Use a different key; if reinstating the revoked key is intended, use `reactivate_authority`. | Attempt `get_authority` to inspect `revoked_at`; re-check with the alternate key. |
| `renew_timestamp` fails with `AuthorityMismatch` | The renewal was signed by a key other than the record's creation authority. There is no transfer of authority for existing records; renew only with the original key while it is active and before any revocation, or accept expiry. | Confirm `get_timestamped_record(record_id).authority`; do not retry with `NEW_KEY`. |
| Renewal rejected with `RecordExpired` / `StaleRenewal` / `RenewalLimitReached` | Record cannot be extended: expired, `timestamp <= last_timestamp`, or 100 renewals reached. | Check `expires_at`, `last_timestamp`, `renewal_count`; document the record as non-renewable and plan for controlled expiry. |
| `FutureTimestamp` / `InvalidRevocationTime` | The timestamp is more than 300 s ahead of ledger time, or `effective_from` is in the future. Refresh `NOW` from the network and use a value at or before the current ledger time. | Re-simulate with the corrected value; verify the ledger time used. |

---

## 7. Quick command reference

```bash
# Set variables (Section 2)
tsa() { stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" -- "$@"; }

# Views
tsa get_authority --key "$KEY"
tsa get_authority_history
tsa get_max_authority_term
tsa get_record_validity
tsa get_prune_grace
tsa get_timestamped_record --record_id "$RECORD_ID"
tsa get_renewal_history --record_id "$RECORD_ID"
tsa verify_timestamp_signature --record_id "$RECORD_ID"
tsa is_timestamp_valid --record_id "$RECORD_ID"

# Admin writes (simulate first with --send=no)
stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" \
  --source "$ADMIN_IDENTITY" --send=no \
  -- add_authority --admin "$ADMIN_ADDRESS" --key "$NEW_KEY" --valid_until "$NEW_VALID_UNTIL"

stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" \
  --source "$ADMIN_IDENTITY" \
  -- add_authority --admin "$ADMIN_ADDRESS" --key "$NEW_KEY" --valid_until "$NEW_VALID_UNTIL"

stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" \
  --source "$ADMIN_IDENTITY" \
  -- renew_authority --admin "$ADMIN_ADDRESS" --key "$KEY" --valid_until "$VALID_UNTIL"

stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" \
  --source "$ADMIN_IDENTITY" \
  -- revoke_authority --admin "$ADMIN_ADDRESS" --key "$OLD_KEY" --effective_from "$EFFECTIVE_FROM"

stellar contract invoke --id "$TSA_CONTRACT" --network "$NETWORK" \
  --source "$ADMIN_IDENTITY" \
  -- reactivate_authority --admin "$ADMIN_ADDRESS" --key "$KEY" --valid_until "$VALID_UNTIL"
```

`--send=no` simulates without submitting; use it before every admin write. The
`--` separator ends the `invoke` options before the contract function name.

### Error quick reference

| Error | Usual cause / resolution |
|-------|--------------------------|
| `UnauthorizedAdmin` | Signer is not the contract admin; check `ADMIN_ADDRESS` and the `--admin` argument. |
| `AuthorityNotFound` | Key is not registered with this contract; check the network and contract ID. |
| `AuthorityAlreadyExists` | Key was registered before, including revoked keys; use a fresh key or `reactivate_authority`. |
| `InvalidAuthorityValidity` | `valid_until <= ledger now`; recompute from current ledger time. |
| `InvalidRevocationTime` | `effective_from > ledger now`; use the current ledger time or a backdated value. |
| `AuthorityRevoked` | Key is revoked (renewing it or revoking twice), or the attestation timestamp falls in a revoked/closed window. |
| `AuthorityTermTooLong` | `renew_authority` value exceeds `now + get_max_authority_term()`; shorten it. |
| `AuthorityExpired` | Attestation timestamp is after `valid_until`; renew the authority or use a current key. |
| `FutureTimestamp` | Attestation timestamp is more than 300 s ahead of ledger time; fix the signer clock. |
| `AuthorityMismatch` | Renewal signed by a key other than the record's creating authority; only the original key can renew. |
| `RecordExpired` / `StaleRenewal` / `RenewalLimitReached` | Record cannot be extended; see `get_timestamped_record`. |

The full variant list lives in
[error-reference.md § Timestamping](../error-reference.md#timestamping).

---

## 8. Related: lifecycle timestamp authorities

The `contracts/lifecycle` contract has a separate timestamp authority registry
used for maintenance-record timestamp tokens. It is indexed by a numeric
`authority_id`, not by public key, and its admin functions are:

- `register_timestamp_authority(admin, public_key) -> authority_id`
- `revoke_timestamp_authority(admin, authority_id)`
- `get_timestamp_authorities()`

`submit_timestamp` on that contract accepts a token from an authority that was
active when the token was issued (`issued_at >= registered_at` and `issued_at <
revoked_at` if revoked). Tokens issued before revocation stay valid, and there
is no backdatable `effective_from` and no `renew_authority` call there.

If your deployment uses both timestamp systems, rotate both deliberately:

1. **Before:** record every `authority_id` and active key via
   `get_timestamp_authorities`; confirm the relayer's current `authority_id`
   and that tokens it issued are still valid.
2. **Register the replacement** with
   `register_timestamp_authority(admin, new_public_key)` and note the returned
   `authority_id`. Check `get_timestamp_authorities` shows the new id active
   with `revoked_at` unset.
3. **Switch the relayer** to the new `authority_id`; submit a canary token and
   verify `get_timestamped_record` / `verify_timestamp` show the new authority.
   Confirm the new token's `issued_at` is later than any stored token for the
   same record (`TimestampNotNewer` otherwise).
4. **Revoke the old authority** with `revoke_timestamp_authority(admin,
   old_authority_id)`. Tokens issued before revocation remain valid
   (`issued_at < revoked_at`); check `get_timestamped_record` for records that
   used the old id and confirm they still verify. A revoked authority cannot
   issue new tokens at or after the revocation ledger time
   (`TimestampAuthorityInactive`).

For the public-key rotation procedure, follow Sections 3–6 above; for the
lifecycle numeric-id registry, use the four steps in this section.
