# Threat Model & Security Analysis

> **Last updated:** 2026-08-31 · **Doc version:** 0.1.0

This document provides a structured threat model for the Mainstay smart contract system using the STRIDE methodology. It is intended to serve as input for security auditors and as a reference for integrators and operators.

---

## System Overview

Mainstay is a decentralized physical infrastructure network (DePIN) built on Stellar Soroban. Four smart contracts interact to create a verifiable maintenance audit trail for industrial assets:

1. **Asset Registry** — Canonical registry of industrial assets
2. **Engineer Registry** — Federated credentialing for maintenance engineers
3. **Lifecycle** — Orchestration contract for maintenance records and collateral scoring
4. **Lending** — DeFi lending contract using collateral scores

**Trust Model:** The system assumes the Stellar network validators are honest and the Soroban host environment is secure. Within the application layer, trust is decentralized: asset owners control their assets, trusted issuers verify engineers, and the admin controls configuration. No single party can unilaterally fabricate maintenance history or manipulate collateral scores.

---

## Threat Actors

### TA-1: Malicious Asset Owner
**Motivation:** Inflate collateral score to obtain larger loans or better financing terms.
**Capabilities:**
- Controls their own assets and can submit transactions
- Can authorize engineers for their assets
- Can propose asset transfers and deprecation

### TA-2: Rogue Engineer
**Motivation:** Submit fraudulent maintenance records for assets they are not authorized to service; collude with asset owners to fabricate history.
**Capabilities:**
- Holds a valid credential from a trusted issuer
- Can call `submit_maintenance` (but only for assets they are authorized for)
- May attempt to maintain access after credential revocation

### TA-3: Compromised Issuer
**Motivation:** Issue credentials to unqualified engineers, enabling fraudulent maintenance records at scale.
**Capabilities:**
- Can register engineers with arbitrary validity periods
- Can revoke credentials they issued
- Trusted by the system (added by admin)

### TA-4: Malicious Admin
**Motivation:** Manipulate configuration (scoring weights, decay rates, eligibility thresholds) to favor specific assets or parties.
**Capabilities:**
- Can update all Lifecycle configuration parameters
- Can pause/unpause contracts
- Can transfer admin role (2-step process)
- Cannot directly forge maintenance records or alter individual asset scores

### TA-5: External Attacker
**Motivation:** Exploit contract vulnerabilities to steal funds, destroy data, or manipulate scores for profit.
**Capabilities:**
- No special privileges in the system
- Can call any public function
- May attempt re-entrancy, front-running, or denial-of-service attacks

### TA-6: DeFi Protocol / Lender
**Motivation:** Obtain accurate collateral scores; may attempt to query scores in ways that advantage their lending position.
**Capabilities:**
- Read-only access to all public query functions
- No mutating capabilities

---

## STRIDE Threat Analysis

### Asset Registry

| Threat | Category | Description | Risk | Mitigation |
|--------|----------|-------------|------|------------|
| T-AR-01 | **S**poofing | Attacker registers an asset impersonating another owner | Medium | `owner.require_auth()` on `register_asset` and `transfer_asset` |
| T-AR-02 | **T**ampering | Owner modifies asset metadata post-registration to misrepresent condition | Low | Metadata updates emit events; full history is not overwritten |
| T-AR-03 | **T**ampering | Attacker manipulates dedup hash to bypass uniqueness check | Medium | SHA-256 hash of full metadata; collision is computationally infeasible |
| T-AR-04 | **R**epudiation | Owner denies having registered or transferred an asset | Low | All mutations emit on-chain events with `owner` and `asset_id` |
| T-AR-05 | **I**nformation Disclosure | Asset metadata is public on-chain | Info | By design — transparency is required for DeFi integration |
| T-AR-06 | **D**enial of Service | Attacker registers many assets to exhaust storage or hit limits | Low | Each registration costs transaction fees; no global cap enforced at contract level |
| T-AR-07 | **D**enial of Service | TTL expiry destroys asset records | Critical | Every `put` operation extends TTL by 30 days; documented in ttl-strategy.md |
| T-AR-08 | **E**levation of Privilege | Unauthorized party calls admin functions | Critical | `admin.require_auth()` on all admin-gated functions |
| T-AR-09 | **E**levation of Privilege | Front-run `initialize_admin` to set attacker as admin | Critical | Deployer signature required; same-block initialization mandated in runbook |
| T-AR-10 | **E**levation of Privilege | Attacker bypasses timelock on admin-initiated asset transfer | Medium | 48-hour timelock with `propose`/`execute` pattern |
| T-AR-11 | **E**levation of Privilege | Single compromised admin key proposes and executes a malicious contract upgrade, replacing contract logic entirely | Critical | Multisig admin quorum (`set_admin_quorum`) recommended for production; `propose_upgrade`/`execute_upgrade` timelock provides a detection window even if quorum is bypassed |

### Engineer Registry

| Threat | Category | Description | Risk | Mitigation |
|--------|----------|-------------|------|------------|
| T-ER-01 | **S**poofing | Unauthorized issuer registers engineers | High | `add_trusted_issuer` is admin-only; `register_engineer` requires issuer auth |
| T-ER-02 | **T**ampering | Issuer backdates credential issuance timestamp | Low | Timestamp is set to `env.ledger().timestamp()` at registration |
| T-ER-03 | **T**ampering | Engineer credential hash is modified after issuance | Low | Immutable after initial registration; renewal creates a new credential |
| T-ER-04 | **R**epudiation | Issuer denies having issued a credential | Low | `register_engineer` emits event with issuer, engineer, and timestamp |
| T-ER-05 | **D**enial of Service | TTL expiry destroys credential records | Critical | All write operations extend TTL; see ttl-strategy.md |
| T-ER-06 | **D**enial of Service | Attacker exhausts issuer registration slots | Low | Issuer list is admin-managed; cost per transaction |
| T-ER-07 | **E**levation of Privilege | Revoked engineer continues to submit maintenance | High | `verify_engineer` returns `false` for revoked credentials; Lifecycle checks before accepting maintenance |
| T-ER-08 | **E**levation of Privilege | Expired credential used during grace period beyond intended window | Medium | Grace period is time-bounded; hard-expired credentials are rejected on renewal |
| T-ER-09 | **E**levation of Privilege | Compromised issuer registers malicious engineers | High | Admin can remove trusted issuers; existing credentials can be individually revoked |

### Lifecycle

| Threat | Category | Description | Risk | Mitigation |
|--------|----------|-------------|------|------------|
| T-LC-01 | **S**poofing | Attacker submits maintenance for an asset they don't own | High | `engineer.require_auth()` + engineer authorization check per asset |
| T-LC-02 | **T**ampering | Engineer modifies maintenance history after submission | Low | `HIST` is append-only; records cannot be updated or deleted |
| T-LC-03 | **T**ampering | Asset owner colludes with engineer to submit fake maintenance | Medium | Collusion risk is inherent; mitigated by credentialing quality and issuer trust |
| T-LC-04 | **T**ampering | Admin changes scoring weights or decay rates to manipulate scores | Medium | Configuration changes use timelock; events are emitted on every config update |
| T-LC-05 | **T**ampering | History pruning removes valuable records | Low | `max_history` is admin-configured; pruned by age (FIFO), not selectively |
| T-LC-06 | **R**epudiation | Engineer denies having submitted a maintenance record | Low | All records are signed with `engineer.require_auth()` and stored on-chain |
| T-LC-07 | **I**nformation Disclosure | Collateral scores and maintenance history are public | Info | By design for DeFi transparency |
| T-LC-08 | **D**enial of Service | Unbounded maintenance history makes `submit_maintenance` too expensive | Medium | `max_history` capped at 200 (default); paginated queries |
| T-LC-09 | **D**enial of Service | TTL expiry destroys maintenance history and scores | Critical | All write paths extend TTL; `get_collateral_score` applies lazy decay and re-extends |
| T-LC-10 | **D**enial of Service | Pause flag TTL expires, silently unpausing a paused contract | Critical | `pause`/`unpause` extend TTL on `PAUSED` key (issue #756) |
| T-LC-11 | **E**levation of Privilege | Cross-contract call to AssetRegistry returns stale/false data | High | Lifecycle verifies asset existence at call time; `try_get_asset` panics on non-existent assets |
| T-LC-12 | **E**levation of Privilege | Cross-contract call to EngineerRegistry bypassed or replayed | High | `get_credential_status` is called at submission time; fallback `verify_engineer` for non-Valid status |
| T-LC-13 | **E**levation of Privilege | Engineer reputation score is manipulated to inflate collateral weight | Medium | Reputation is read from EngineerRegistry at submission time; not cached in Lifecycle |
| T-LC-14 | **E**levation of Privilege | Admin instantly swaps engineer/asset registry to a malicious contract (#1256) | Critical | Registry address changes now require a 48-hour timelock via `propose_update_{asset,engineer}_registry` → `execute_update_{asset,engineer}_registry`; direct `update_*_registry` calls are blocked without a prior proposal |
| T-LC-15 | **D**enial of Service | Admin list unbounded — O(n) scan in `require_quorum` approaches instruction limits (#1259) | Medium | `set_admin_quorum` now rejects lists with more than `MAX_ADMINS` (10) addresses; error `TooManyAdmins` (39) |

### Lending

| Threat | Category | Description | Risk | Mitigation |
|--------|----------|-------------|------|------------|
| T-LN-01 | **S**poofing | Attacker requests a loan for another borrower's address | High | `borrower.require_auth()` on `request_loan` |
| T-LN-02 | **T**ampering | Borrower repays less than owed, bypassing interest calculation | High | Yield BPS is applied in contract logic; repayment amount is validated |
| T-LN-03 | **T**ampering | Admin changes yield or slash BPS retroactively | Medium | Config changes only affect future loans, not active ones |
| T-LN-04 | **R**epudiation | Borrower denies taking a loan | Low | On-chain loan record with `borrower` address |
| T-LN-05 | **D**enial of Service | TTL expiry destroys loan records, freezing vouched funds | Critical | All write paths extend TTL |
| T-LN-06 | **E**levation of Privilege | Admin withdraws slash balance without authorization | Medium | `admin.require_auth()` on `withdraw_slash` |
| T-LN-07 | **D**enial of Service | Pause flag TTL expiry silently unpauses contract | Critical | Same mitigation as Lifecycle T-LC-10 |

---

## Timestamping Contract Threats

### Timestamping Contract

| Threat | Category | Description | Risk | Mitigation |
|--------|----------|-------------|------|------------|
| T-TS-01 | **T**ampering | Attacker forges a creation timestamp for a maintenance record | High | Every timestamp requires a valid Ed25519 signature from a registered authority; the contract verifies the signature on-chain |
| T-TS-02 | **T**ampering | Submitter back-dates a timestamp beyond the authority's validity window | Medium | `check_authority_window` rejects attestations whose time is outside `[added_at, valid_until]` |
| T-TS-03 | **T**ampering | Submitter supplies a timestamp ahead of the ledger clock | Medium | `FutureTimestamp` is returned when `timestamp > ledger_time + MAX_CLOCK_SKEW_SECS` (300 s) |
| T-TS-04 | **E**levation of Privilege | **Authority key compromise** — attacker obtains an active TSA private key and creates back-dated timestamps for records that do not exist | **Critical** | See T-TS-04 expanded scenario below |
| T-TS-05 | **R**epudiation | Authority denies having signed a record | Low | The creation signature is stored immutably in the `TimestampedRecord`; any observer can verify it |
| T-TS-06 | **D**enial of Service | Admin revokes all authorities, making `submit_timestamp` permanently unusable | Medium | Revocation is admin-only; a multisig admin quorum prevents unilateral revocation |
| T-TS-07 | **D**enial of Service | TTL expiry silently removes timestamped records | Critical | Every write extends TTL; records are kept until `expires_at + grace_period`; see ttl-strategy.md |
| T-TS-08 | **T**ampering | Admin reinstates a revoked key after the revocation window, allowing previously invalid signatures to become valid | Medium | `RevokedWindow` entries are recorded on reinstatement; `in_revoked_window` rejects any timestamp whose time falls in a closed revocation window even after the key is back in service |

#### T-TS-04 expanded: Authority key compromise and back-dated timestamps

**Scenario**

An attacker compromises a TSA Ed25519 private key (for example by phishing the
key-custodian, exploiting a signing proxy, or obtaining leaked key material).
The attacker:

1. Selects a maintenance record for an asset whose collateral score they want to
   inflate.
2. Constructs an attestation message with a `timestamp` in the past — e.g., two
   years before the current ledger time — that falls within the authority's
   historical validity window (`added_at` ≤ `timestamp` ≤ `valid_until`).
3. Signs the message with the stolen key and submits it via `submit_timestamp`.
4. The contract accepts the record (the creation timestamp is in the past, the
   authority is still live, and the clock-skew check only rejects future-dated
   values, not past-dated ones).
5. The forged record inflates the asset's maintenance history, boosting its
   collateral score and making it eligible for a larger loan.

If the authority is later discovered to be compromised and the admin calls
`revoke_authority`, the `revoked_at` timestamp can be back-dated to the
earliest moment the key was believed to have been compromised. Any timestamp
whose `created_at` is **at or after** that back-dated `revoked_at` is
retrospectively invalidated by `is_valid_timestamp`.

**Records affected**

All `TimestampedRecord` entries where:
- `record.authority == compromised_key`, **and**
- `record.created_at >= auth.revoked_at` (the back-dated compromise time).

Records created before `revoked_at` are unaffected because the authority was
considered trustworthy for that period.

**Mitigations**

| Mitigation | Detail |
|------------|--------|
| **Back-dated revocation** | `revoke_authority` accepts any `revoked_at ≤ ledger_time`. The admin should set `revoked_at` to the earliest time the key could have been compromised, invalidating all records issued in the compromise window. |
| **Post-revocation validity check** | `is_valid_timestamp` returns `false` for records whose `created_at ≥ auth.revoked_at`, so DeFi consumers reading scores do not rely on forged records once the admin acts. |
| **Revocation window persistence** | If the key is later reinstated, `RevokedWindow{from: revoked_at, until: reinstatement_time}` is stored permanently. `in_revoked_window` rejects records in that window forever, so reinstating the key does not resurrect forged records. |
| **Revocation delay** | There is no enforced delay before revocation takes effect; the admin can revoke immediately. Operators should monitor for unexpected `submit_timestamp` calls (event `TS_NEW`) and revoke as soon as a compromise is suspected. |
| **Authority term cap** | `MAX_AUTHORITY_TERM_SECS` limits how far into the future an authority can be valid. A shorter term reduces the window of exposure: a compromised key can only forge timestamps within its validity window, not for all time. |
| **Multi-authority rotation** | Using multiple independent TSA keys reduces the blast radius of a single compromise. Operators should rotate authority keys on a schedule shorter than their validity window. |

**Residual risk**

Records forged before the admin discovers and revokes the key remain valid until
revocation. The back-dating mechanism covers known compromise times, but if the
attacker kept their activity hidden, the admin may set `revoked_at` too late,
leaving some forged records valid. Operators should cross-reference on-chain
`TS_NEW` events against their off-chain TSA signing logs to detect anomalies.

---

## Cross-Contract Attack Vectors

### CC-01: State Drift Between Contracts
**Description:** Asset is deleted or deprecated in AssetRegistry after Lifecycle has already verified its existence but before the maintenance record is written. This could lead to maintenance records for non-existent assets.

**Risk:** High
**Mitigation:** Cross-contract calls are made atomically within a single transaction. Soroban's transaction model ensures that all contract calls within a transaction succeed or fail together. Note: there are two distinct lifecycle transitions: (1) **Deprecation** (`deprecate_asset`) is owner-only and immediate — this is acceptable because the owner has the right to signal end-of-life and zero out their own collateral score. (2) **Deregistration** (`propose_deregister_asset` → `execute_deregister_asset`) uses a 48-hour timelock, providing a window for detection before permanent removal.

### CC-02: Cross-Contract Re-entrancy
**Description:** Lifecycle calls AssetRegistry and EngineerRegistry. If either were to call back into Lifecycle, state could be manipulated.

**Risk:** Medium
**Mitigation:** Soroban contracts are Wasm-based and isolated. Cross-contract calls execute in the called contract's context. Re-entrancy is limited—the called contract cannot call back into the caller in the same invocation. Lifecycle performs local validation and state writes before external calls.

### CC-03: Registry Address Substitution Attack
**Description:** If the registry binding addresses (`REGISTRY`, `ENG_REG`) can be changed after initialization, a compromised or malicious admin can redirect Lifecycle to attacker-controlled contracts that return forged asset ownership or engineer credential status. Previous versions applied the change immediately on a single admin call with no delay.

**Risk:** Critical
**Mitigation (fixed in #1256):** Registry address changes now follow the same two-step timelocked pattern as all other critical config mutations:
1. Admin calls `propose_update_asset_registry` or `propose_update_engineer_registry` — stores the pending address and starts the 48-hour timelock.
2. After `TIMELOCK_DELAY_SECS` (172,800 seconds) has elapsed, the admin calls `execute_update_asset_registry` or `execute_update_engineer_registry` to apply the change.
3. The legacy single-step `update_asset_registry` / `update_engineer_registry` entry points are now gated: they require an active, unexpired `AST_REG` / `ENG_REG` timelock to be present and consume it when called, preventing any instantaneous registry swap.

**Trust Model for Registry Addresses:**
- The asset registry and engineer registry addresses are set at `initialize` time by the deployer and cannot be changed without a 48-hour window visible to all chain observers.
- The 48-hour window is intentionally longer than Stellar network upgrade cycles, giving integrators and lenders sufficient time to detect and respond to any unexpected registry change.
- Registry address changes emit `PROP_AST` / `PROP_ENG` events (propose) and `REG_AST` / `REG_ENG` events (execute) that monitoring infrastructure should alert on.
- For mainnet deployments, the admin should be a multisig account so no single key can unilaterally schedule a registry swap.
- Operators running production deployments should subscribe to `ADM_AUD` events and treat any `PROP_AST` or `PROP_ENG` event as a critical alert requiring manual review before the 48-hour window expires.

### CC-04: Stale Data from Read-Only Cross-Contract Calls
**Description:** Lifecycle reads asset data from AssetRegistry. If AssetRegistry's TTL has expired and data is stale, Lifecycle could operate on incorrect data.

**Risk:** High
**Mitigation:** Both contracts extend TTL on every write. `get_collateral_score` calls `try_get_asset` which panics if the asset doesn't exist. Soroban's storage model ensures reads return the latest written value or nothing.

---

## Storage & TTL Threats

### ST-01: Silent Persistent Storage Expiry
Persistent storage entries expire silently after TTL. Without explicit extension, any stored data can be lost. This affects all four contracts.

**Affected data:** Asset records, maintenance history, engineer credentials, collateral scores, loan records, configuration.

**Mitigation:** Every `put`/`set` call in all contracts is followed by `extend_ttl(THRESHOLD, TARGET)` where `THRESHOLD = TARGET = 518,400` ledgers (~30 days).

**Verification:** See `docs/ttl-strategy.md` for the complete key-to-extension mapping.

### ST-02: Instance Storage Expiry
Instance storage holds critical configuration: admin address, trusted issuer list, registry bindings. If it expires, admin operations and cross-contract bindings panic with `NotInitialized`.

**Mitigation:** All admin-mutating functions call `env.storage().instance().extend_ttl(518400, 518400)`.

### ST-03: Pause Flag Expiry (Issue #756)
The pause flag is stored in persistent storage. If it expires while the contract is paused, the `unwrap_or(false)` default returns `false`, silently unpausing the contract.

**Mitigation:** `pause()` and `unpause()` explicitly extend TTL on the `PAUSED` key. All four contracts implement this.

---

## Deployment & Initialization Threats

### DI-01: Uninitialized Contract Exploitation
Between deployment and `initialize_admin`/`initialize`, anyone could call uninitialized functions.

**Mitigation:** All functions check initialization state and panic with `NotInitialized` if called before setup. Deploy + initialize must be done in the same transaction block.

### DI-02: Admin Key Compromise During Deployment
The deployer key is the most critical key during deployment. If compromised, the attacker can set themselves as admin.

**Mitigation:** Use a cold wallet for deployment; transfer admin to a multisig account after initialization. Store deployer key in a hardware wallet or secrets manager (HashiCorp Vault).

### DI-03: Admin Key Compromise + Contract Upgrade Attack
**Description:** All four contracts (Asset Registry, Engineer Registry, Lifecycle, Lending) expose admin-gated `propose_upgrade(admin, new_wasm_hash)` / `execute_upgrade(admin)` functions that swap the contract's WASM code entirely. If a **single** admin key is compromised — via phishing, a leaked signer, a malicious dependency in a signing tool, or physical key theft — the attacker can propose an upgrade to arbitrary malicious WASM. Because contract logic is Turing-complete, a successful upgrade attack is total: the attacker could drain lending vaults, forge collateral scores, fabricate credentials, or remove all remaining access controls in one shot. This is qualitatively worse than any single-function exploit in the STRIDE tables above, because it replaces the rules those tables assume.

**Risk:** Critical

**Mitigation — Multisig Admin Quorum (primary defense):**
Production deployments should never run with a single admin key holding unilateral upgrade power. `set_admin_quorum(admin, new_admins, threshold)` converts the contract from single-admin mode to **M-of-N quorum mode**: once `admin_threshold > 1`, `require_quorum()` collects authorization from distinct admin addresses (deduplicated so one compromised signer cannot cast multiple votes) and blocks any admin-gated call — including `propose_upgrade`/`execute_upgrade` — until the threshold is met. A single compromised key is therefore insufficient to propose or execute an upgrade on its own; the attacker would need to separately compromise `threshold` independent keys, ideally held by different people/organizations/hardware wallets. See the runbook's [key management section](deployment-runbook.md#66-key-management-differences) for mainnet key custody guidance, and configure quorum immediately after initialization — see [DI-02](#di-02-admin-key-compromise-during-deployment) for the same principle applied to the deployer key itself.

**Mitigation — Upgrade Timelock (defense in depth):**
Even with quorum configured, upgrades are not instantaneous. `propose_upgrade` only records an intended `new_wasm_hash`; `execute_upgrade` is rejected until the configured timelock delay has elapsed (mirroring the 48-hour pattern used for asset deregistration in [CC-01](#cc-01-state-drift-between-contracts)). This delay exists specifically so that a malicious or erroneous upgrade proposal is **visible on-chain before it can take effect** — monitoring the `UPGRADE` event (emitted on both propose and execute, per [Section 5.1](deployment-runbook.md#51-event-monitoring) of the runbook) gives operators, auditors, and the community a window to detect an unauthorized proposal and respond (e.g., rally remaining quorum signers to avoid reaching threshold, or coordinate an off-chain response) before the malicious code goes live. The timelock does not prevent an attacker who already controls full quorum, but it removes the possibility of an instant, undetected upgrade — the two mitigations are complementary, not redundant: quorum raises the bar to *execute* an upgrade at all, and the timelock ensures that even a successful proposal is not silent.

**Residual risk:** If an attacker compromises `threshold` or more admin keys simultaneously (e.g. all keys custodied by the same operator, or a coordinated multi-party attack), both mitigations are bypassed. Operators should ensure quorum signers are held by genuinely independent parties/devices, not merely different key files on the same machine.

### DI-04: Testnet → Mainnet Configuration Drift
Testnet configuration accidentally carried to mainnet (wrong admin, wrong thresholds).

**Mitigation:** `scripts/deploy_testnet.sh` hard-rejects non-testnet networks. Mainnet deployment is manual with `--network mainnet`.

---

## Economic & Game-Theoretic Threats

### EG-01: Score Inflation via Fake Maintenance
**Description:** Asset owner colludes with a credentialed engineer to submit fictitious maintenance records, inflating the collateral score.

**Risk:** Medium
**Mitigation:** Engineer credentialing creates accountability. Issuers vet engineers. Repeated fraud by an engineer leads to credential revocation, destroying their on-chain reputation. The `reputation_score` in EngineerRegistry further weights score increments; low-reputation engineers contribute less to collateral scores.

### EG-02: Decay Avoidance via Minimal Maintenance
**Description:** Asset owner submits minimal maintenance at exactly the decay interval to maintain the score without real upkeep.

**Risk:** Medium
**Mitigation:** Task weights differentiate minor maintenance (2 pts) from major overhauls (10 pts). Small tasks cannot offset decay indefinitely. The recency-weighted dual-model scoring penalizes assets with only old, minor records.

### EG-03: Lending Contract Griefing
**Description:** Attacker vouches for a borrower with a tiny stake, knowing the borrower will default, just to consume storage and compute resources.

**Risk:** Low
**Mitigation:** `min_stake` configuration prevents trivial vouches. Transaction fees make this uneconomical at scale.

### EG-04: Slash Balance Manipulation
**Description:** Admin could set `slash_bps` to 100% (10,000 BPS) to slash the full voucher stake on any default, even for minor defaults.

**Risk:** Low (admin is trusted)
**Mitigation:** Admin is a trusted role. Configuration changes emit events. For mainnet, admin should be a multisig account, making unilateral config changes impossible.

### EB-01: Engineer Bond Recovery Depends on the Admin Key
**Description:** After a slash, `withdraw_bond` requires the engineer's good-job streak to reach `RECOVERY_STREAK`. The streak changes only through `record_performance`, which is admin-only. If the admin key is lost, or the admin is removed, a slashed engineer's remaining stake could never be withdrawn.

**Risk:** Medium (loss of availability for slashed engineers' funds; no direct theft)
**Mitigation:** `withdraw_bond` has a time-based exit. `SLASH_EXIT_SECS` (180 days) after the most recent slash, the streak requirement no longer applies and the engineer may withdraw. Each slash restarts the window. The admin can still delay an exit by slashing again, so the admin's power to restart the window is part of the residual risk. Operators should keep the admin under multisig control, as with EG-04.

---

## Risk Matrix Summary

| Risk Level | Count | Examples |
|-----------|-------|---------|
| **Critical** | 11 | TTL expiry (all contracts), pause flag expiry, front-run initialization (DI-03 / T-LC-15), registry binding immutability, TSA key compromise (T-TS-04) |
| **High** | 11 | Cross-contract state drift, unauthorized engineer maintenance, compromised issuer, loan spoofing, same-registry misconfiguration (T-LC-14), forged timestamp signature (T-TS-01) |
| **Medium** | 13 | Score inflation via collusion, decay avoidance, configuration manipulation, dedup bypass, back-dated timestamp (T-TS-02 / T-TS-03), authority-only revocation (T-TS-06), revocation window bypass (T-TS-08) |
| **Low** | 12 | Metadata modification, history pruning, backdated credentials, griefing attacks, repudiation of authority signature (T-TS-05) |
| **Informational** | 2 | Public data visibility (by design) |

---

## Audit Focus Areas

Based on this threat model, auditors should prioritize:

1. **TTL extension coverage** — Verify every `put`/`set` has a corresponding `extend_ttl` (see SOR-01, SOR-02 in `audit-report.md`)
2. **Cross-contract authorization** — Verify Lifecycle correctly checks both AssetRegistry and EngineerRegistry before accepting maintenance (see CC-01, T-LC-11, T-LC-12)
3. **Access control completeness** — Verify all admin, owner, issuer, and engineer functions require proper authorization (see T-AR-08, T-ER-01, T-LC-01)
4. **Arithmetic safety** — Verify score calculations, decay computations, and BPS math use checked/saturating operations (see SOR-06)
5. **State machine validation** — Verify credential lifecycle (Valid → GracePeriod → HardExpired) and asset lifecycle (Active → Deprecated → Decommissioned) are correctly enforced (see SOR-10)
6. **Deployment security** — Verify initialization is front-run resistant and deployment runbook is followed (see DI-01, DI-02)
7. **Pause mechanism integrity** — Verify pause flags cannot silently expire (see ST-03, SOR-02)

---

## References

- [Architecture Overview](architecture.md)
- [Security Audit Report](audit-report.md)
- [Deployment Runbook](deployment-runbook.md)
- [TTL Strategy](ttl-strategy.md)
- [Access Control Model](access-control.md)
- [Collateral Scoring Model](collateral-scoring.md)
- [Engineer Credentialing](credentialing.md)
- [Asset Lifecycle](asset-lifecycle.md)
- [Timestamping](timestamping.md)
- [Security Policy](../SECURITY.md)
