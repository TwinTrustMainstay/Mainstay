# Complete Event Reference Guide

> **Last updated:** 2026-12-23 · **Doc version:** 0.1.0

This reference guide provides a comprehensive overview of all smart contract events emitted by the Mainstay protocol on the Stellar network (Soroban). It serves as an authoritative guide for off-chain indexers, analytics engines, subgraphs, and lender integration services.

---

## Table of Contents

1. [Soroban Event Architecture](#soroban-event-architecture)
2. [AssetRegistry Contract Events](#assetregistry-contract-events)
3. [EngineerRegistry Contract Events](#engineerregistry-contract-events)
4. [Lifecycle Contract Events](#lifecycle-contract-events)
5. [Lending Contract Events](#lending-contract-events)
6. [Bridge Contract Events](#bridge-contract-events)
7. [Insurance Pool Contract Events](#insurance-pool-contract-events)
8. [EngineerBond Contract Events](#engineerbond-contract-events)
9. [Governance Contract Events](#governance-contract-events)
10. [Timestamping Contract Events](#timestamping-contract-events)
11. [Emitted Topic Inventory](#emitted-topic-inventory)
12. [Parsing Event Data](#parsing-event-data)
   - [TypeScript Parsing Example](#typescript-parsing-example)
   - [Rust Event Parsing Example](#rust-event-parsing-example)
13. [Subscription & Indexing Strategies](#subscription--indexing-strategies)

---

## Soroban Event Architecture

Mainstay contracts emit events using Soroban's `env.events().publish(topics, data)` system.

## Event Topic Naming Rule

**All event topics MUST use UPPER_SNAKE_CASE notation** with `symbol_short!`. This convention enables indexers to subscribe uniformly across all Mainstay contracts without needing contract-specific knowledge.

- **Format**: `symbol_short!("UPPER_SNAKE_CASE")`, e.g., `symbol_short!("TS_NEW")`, `symbol_short!("INC_OPEN")`, `symbol_short!("NFT_XFER")`, `symbol_short!("BOND_WDRW")`
- **Rationale**: UPPER_SNAKE_CASE provides a predictable, parseable format that indexers can filter on using Soroban RPC topic filters. The symbol string is the first (and often only) topic, making it easy to match events across contracts.
- **Examples of compliant topics**: `TS_NEW`, `INC_OPEN`, `NFT_XFER`, `BOND_WDRW`, `GOV_MINT`, `REG`, `DEPR`, `XFER`
- **Examples of non-compliant topics**: `bond_post`, `inc_open`, `nft_xfer`, `bond_wdrw` (lowercase variants)

> **Migration path**: New events should adopt UPPER_SNAKE_CASE. Existing lowercase topics are documented in their respective contract sections but indexers should treat the UPPER_SNAKE_CASE version as the canonical filter key when subscribing across contracts.

---

## AssetRegistry Contract Events

An event consists of two key components:
- **Topics (`Vec<Val>`)**: Indexed header attributes used by Soroban RPC nodes for quick filtering. Topics contain fixed symbols and key entity identifiers (such as `asset_id`, `engineer` Address, or `borrower` Address).
- **Data (`Val`)**: The event payload, encoded as a primitive value, tuple, or custom Soroban struct containing detailed context.

---

## AssetRegistry Contract Events

The `AssetRegistry` contract manages equipment registration, ownership transfers, deprecation, and deregistration timelocks.

### 1. `REG` — Asset Registered

Emitted when a new physical or industrial asset is successfully registered on-chain.

- **Topics**: `(Symbol("REG"), asset_id: u64)`
- **Data**: `(owner: Address, asset_type: Symbol, serial_number: String, timestamp: u64)`
- **Emission Conditions**: Called inside `register_asset` upon valid input verification and non-duplicate serial number validation.
- **Use Cases**: Off-chain indexers create new asset entities; lenders update collateral availability feeds.

### 2. `DEPR` — Asset Deprecated

Emitted when an asset owner voluntarily marks an asset as deprecated/retired.

- **Topics**: `(Symbol("DEPR"), asset_id: u64)`
- **Data**: `(owner: Address, reason: String, timestamp: u64)`
- **Emission Conditions**: Called inside `deprecate_asset` by the asset owner.
- **Use Cases**: Triggers automatic collateral score zeroing on indexers; notifies active lenders of asset retirement.

### 3. `XFER` — Asset Transferred

Emitted when an asset owner transfers ownership to a new address.

- **Topics**: `(Symbol("XFER"), asset_id: u64)`
- **Data**: `(old_owner: Address, new_owner: Address, timestamp: u64)`
- **Emission Conditions**: Called inside `transfer_asset`.
- **Use Cases**: Updates asset ownership registries; verifies collateral title during loan origination or liquidation.

### 4. `PROP_DEREG` — Deregistration Proposed

Emitted when an admin or owner initiates the 48-hour timelock to deregister an asset.

- **Topics**: `(Symbol("PROP_DEREG"), asset_id: u64)`
- **Data**: `(proposer: Address, execution_timestamp: u64)`
- **Emission Conditions**: Called inside `propose_deregister_asset`.
- **Use Cases**: Alert lenders of pending collateral removal; start timelock monitoring.

### 5. `EXEC_DEREG` — Deregistration Executed

Emitted when the 48-hour timelock expires and deregistration is finalized.

- **Topics**: `(Symbol("EXEC_DEREG"), asset_id: u64)`
- **Data**: `(executor: Address, timestamp: u64)`
- **Emission Conditions**: Called inside `execute_deregister_asset`.
- **Use Cases**: Remove asset from active indexer indices; mark collateral as purged.

### 6. `CAN_DEREG` — Deregistration Cancelled

Emitted when a proposed deregistration is cancelled before execution.

- **Topics**: `(Symbol("CAN_DEREG"), asset_id: u64)`
- **Data**: `(canceller: Address, timestamp: u64)`
- **Emission Conditions**: Called inside `cancel_deregister_asset`.
- **Use Cases**: Reset pending removal alerts; restore standard monitoring.

### 7. Administrative Events (`INIT`, `PAUSED`, `UNPAUSED`, `PROP_ADM`, `ADM_SET`)

- **Topics**: 
  - `(Symbol("INIT"), admin: Address)`
  - `(Symbol("PAUSED"), admin: Address)`
  - `(Symbol("UNPAUSED"), admin: Address)`
  - `(Symbol("PROP_ADM"), current_admin: Address)`
  - `(Symbol("ADM_SET"), new_admin: Address)`
- **Data**: `(timestamp: u64)` or `(pending_admin: Address)`
- **Emission Conditions**: Emitted during system initialization, pause/unpause toggles, and two-step admin transfers.
- **Use Cases**: System security auditing and protocol state monitoring.

---

## EngineerRegistry Contract Events

The `EngineerRegistry` contract manages licensed maintenance engineers, their specializations, and authorized identity issuers.

### 1. `ENG_REG` — Engineer Registered

Emitted when a certified engineer is registered by an authorized issuer.

- **Topics**: `(Symbol("ENG_REG"), engineer: Address)`
- **Data**: `(license_number: String, expiration_date: u64)`
- **Emission Conditions**: Called inside `register_engineer`.
- **Use Cases**: Populate engineer directory; schedule license expiration tracking.

### 2. `ENG_UPD` — Engineer Credentials Updated

Emitted when an engineer's license details or expiration date are updated.

- **Topics**: `(Symbol("ENG_UPD"), engineer: Address)`
- **Data**: `(new_license_number: String, new_expiration_date: u64)`
- **Emission Conditions**: Called inside `update_engineer`.
- **Use Cases**: Maintain up-to-date credential status in off-chain databases.

### 3. `ENG_DEACT` / `ENG_REACT` — Engineer Status Changed

Emitted when an engineer is deactivated or reactivated.

- **Topics**: `(Symbol("ENG_DEACT"), engineer: Address)` / `(Symbol("ENG_REACT"), engineer: Address)`
- **Data**: `(actor: Address, reason: String)`
- **Emission Conditions**: Called inside `deactivate_engineer` / `reactivate_engineer`.
- **Use Cases**: Restrict or re-enable engineer maintenance submission privileges on frontends.

### 4. `SPEC_ADD` / `SPEC_RM` — Specialization Modified

Emitted when a specialization (e.g., `"TURBINE_CERT"`, `"ELECTRICAL"`) is assigned or removed.

- **Topics**: `(Symbol("SPEC_ADD"), engineer: Address)` / `(Symbol("SPEC_RM"), engineer: Address)`
- **Data**: `(specialization: Symbol,)`
- **Emission Conditions**: Called inside `add_specialization` / `remove_specialization`.
- **Use Cases**: Filter engineers by qualifications for scheduled maintenance jobs.

### 5. `ISS_ADD` / `ISS_RM` — Identity Issuer Modified

Emitted when an admin grants or revokes issuer status.

- **Topics**: `(Symbol("ISS_ADD"), admin: Address)` / `(Symbol("ISS_RM"), admin: Address)`
- **Data**: `(issuer: Address,)`
- **Emission Conditions**: Called inside `add_issuer` / `remove_issuer`.
- **Use Cases**: Track protocol access control changes.

---

## Lifecycle Contract Events

The `Lifecycle` contract handles equipment maintenance records, collateral scoring formulas, score decay, and record retention.

### 1. `MAINT_SUB` — Maintenance Record Submitted

Emitted whenever a certified engineer logs a completed maintenance task for an asset.

- **Topics**: `(Symbol("MAINT_SUB"), asset_id: u64)`
- **Data**: `(engineer: Address, task_type: Symbol, score_impact: u32, timestamp: u64)`
- **Emission Conditions**: Called inside `submit_maintenance` after verifying engineer credentials and asset status.
- **Use Cases**: Recompute off-chain collateral score trends; audit maintenance history log.

### 2. `SCORE_UPD` — Collateral Score Recalculated

Emitted when an asset's collateral score changes (either through new maintenance or lazy decay calculation).

- **Topics**: `(Symbol("SCORE_UPD"), asset_id: u64)`
- **Data**: `(old_score: u32, new_score: u32, recalculated_at: u64)`
- **Emission Conditions**: Emitted inside `get_collateral_score` or maintenance submission.
- **Use Cases**: Alert lenders when collateral score drops below minimum thresholds; trigger automated margin calls.

### 3. `CFG_UPD` & `TSK_WT` — Scoring Parameters Updated

Emitted when admin modifies scoring constants or task type weightings.

- **Topics**: `(Symbol("CFG_UPD"), param: Symbol)` / `(Symbol("TSK_WT"), task_type: Symbol)`
- **Data**: `(old_value: u32, new_value: u32)`
- **Emission Conditions**: Called in admin parameters update functions.
- **Use Cases**: Synchronize off-chain valuation models with contract state.

### 4. `PRUNED` — Maintenance Records Pruned

Emitted when expired maintenance records beyond the retention TTL are pruned.

- **Topics**: `(Symbol("PRUNED"), asset_id: u64)`
- **Data**: `(pruned_count: u32, timestamp: u64)`
- **Emission Conditions**: Called during automated or manual storage garbage collection.
- **Use Cases**: Maintain indexer sync with state storage limits.

### 5. `WT_PROP` — Weight Change Proposed

Emitted when an admin proposes a new task-type weight via the governance timelock.

- **Topics**: `(Symbol("WT_PROP"), task_type: Symbol)`
- **Data**: `(admin: Address, new_weight: u32, proposed_at: u64)`
- **Emission Conditions**: Called inside `propose_weight_change` after validation.
- **Use Cases**: Track pending governance proposals; alert off-chain systems of upcoming scoring changes.

### 6. `WT_EXEC` — Weight Change Executed

Emitted when a pending weight-change proposal is executed after the timelock expires.

- **Topics**: `(Symbol("WT_EXEC"), task_type: Symbol)`
- **Data**: `(admin: Address, new_weight: u32, executed_at: u64)`
- **Emission Conditions**: Called inside `execute_weight_change` after timelock verification.
- **Use Cases**: Synchronize off-chain scoring models with new task weights; audit governance execution.

### 7. `RECONSTR` — History Anchored to Snapshot

Emitted when maintenance history is anchored to a previously-recorded health snapshot.

- **Topics**: `(Symbol("RECONSTR"), asset_id: u64)`
- **Data**: `(snapshot_index: u32, score: u32, snapshot_timestamp: u64)`
- **Emission Conditions**: Called inside `anchor_history_to_snapshot` to mark snapshot as anchor point.
- **Use Cases**: Signal off-chain indexers that reconstructed history is available; validate collateral score continuity.

---

## Lending Contract Events

The `Lending` contract manages loan requests, voucher staking, lien attachments, repayment, and default liquidations.

### 1. `LOAN_REQ` — Loan Requested

Emitted when a borrower opens a new loan request.

- **Topics**: `(Symbol("LOAN_REQ"), borrower: Address)`
- **Data**: `(amount: u64, deadline: u64)`
- **Emission Conditions**: Called inside `request_loan`.
- **Use Cases**: Display active loan requests on lender dashboards.

### 2. `VOUCH` — Voucher Staked

Emitted when a voucher stakes collateral tokens to back a loan.

- **Topics**: `(Symbol("VOUCH"), borrower: Address)`
- **Data**: `(voucher: Address, stake_amount: u64)`
- **Emission Conditions**: Called inside `vouch`.
- **Use Cases**: Track total staked backing per loan; build voucher leaderboard.

### 3. `LIEN_REC` — Collateral Lien Recorded

Emitted when a lender's encumbrance/lien is officially attached to an asset.

- **Topics**: `(Symbol("LIEN_REC"), asset_id: u64)`
- **Data**: `(lender: Address, loan_id: u64, amount: u64)`
- **Emission Conditions**: Called inside `record_lien` by contract admin.
- **Use Cases**: Track encumbered asset collateral; prevent double-mortgaging of physical equipment.

### 4. `LIEN_REL` — Collateral Lien Released

Emitted when a lien is removed following loan repayment or agreement settlement.

- **Topics**: `(Symbol("LIEN_REL"), asset_id: u64)`
- **Data**: `(lender: Address, loan_id: u64)`
- **Emission Conditions**: Called inside `release_lien`.
- **Use Cases**: Unencumber asset; update borrower credit capacity.

### 5. `LOAN_REP` — Loan Repaid

Emitted when a loan is fully paid off with interest/yield.

- **Topics**: `(Symbol("LOAN_REP"), borrower: Address)`
- **Data**: `(borrower: Address, total_yield: u64)`
- **Emission Conditions**: Called inside `repay`.
- **Use Cases**: Trigger automatic lien release workflow; distribute voucher rewards.

### 6. `LOAN_SLASH` — Loan Defaulted / Slashed

Emitted when a defaulted loan is slashed by admin after missing deadline.

- **Topics**: `(Symbol("LOAN_SLASH"), borrower: Address)`
- **Data**: `(borrower: Address, slashed_amount: u64)`
- **Emission Conditions**: Called inside `slash`.
- **Use Cases**: Initiate collateral liquidation flow; penalize defaulting borrower rating.

---

## Bridge Contract Events

The Bridge contract emits the events below from `contracts/bridge`. Every event has exactly one topic: its symbol. The remaining values are the event data tuple, in the order shown. Soroban integer values retain their declared widths; token amounts are signed `i128` values in the token's smallest units.

| Event | Data payload (ordered fields and Soroban types) | Emission condition |
|---|---|---|
| `BR_OUT` | `(dest_chain: u32, nonce: u64, sender: Address, token: Address, amount: i128, dest_address: Bytes)` | `bridge_out` succeeds after validating the destination chain, token allowlist, amount and destination address, transferring the tokens into bridge custody, and incrementing that destination chain's nonce. |
| `BR_REL` | `(source_chain: u32, nonce: u64, recipient: Address, token: Address, amount: i128, approvers: Vec<Address>)` | A release receives enough distinct relayer attestations, satisfies the chain's minimum source confirmations and rolling outflow cap, and the bridge transfers the escrowed tokens to the recipient. `approvers` preserves attestation order. |
| `BR_ALERT` | `(source_chain: u32, window_outflow: i128, window_cap: i128)` | A successful inbound release causes the rolling outflow total to cross the configured alert threshold for that source chain. It is emitted only on the below-to-at/above threshold transition within the active window. |
| `BR_SWP_N` | `(swap_id: u64, sender: Address, hashlock: BytesN<32>, expiry: u64, amount: i128)` | `create_swap` succeeds after validating the swap parameters and locking the offered tokens in the bridge. |
| `BR_SWP_C` | `(swap_id: u64, preimage: Bytes)` | `claim_swap` receives a preimage whose SHA-256 hash matches the stored hashlock before expiry, marks the swap claimed, and transfers the tokens to the recipient. |
| `BR_SWP_R` | `(swap_id: u64, sender: Address, token: Address, amount: i128)` | `refund_swap` succeeds after expiry for a still-open swap, marks it refunded, and returns the escrowed tokens to the sender. |
| `BR_PAUSE` | `(admin: Address)` | The authorized admin calls `pause`; new bridge-out, release-attestation, and swap-creation operations are blocked. |
| `BR_RESUME` | `(admin: Address)` | The authorized admin calls `unpause` to resume operations. |
| `BR_RELAYS` | `(admin: Address, threshold: u32, relayers: Vec<Address>)` | The authorized admin successfully replaces the relayer set and required attestation threshold after validating uniqueness, size, and threshold bounds. |
| `BR_CH_ADD` | `(admin: Address, chain_id: u32, config: ChainConfig)` | The authorized admin registers a new non-reserved chain ID with a valid configuration. |
| `BR_CH_UPD` | `(admin: Address, chain_id: u32, config: ChainConfig)` | The authorized admin updates the configuration of an already registered chain. |
| `BR_CH_ENB` | `(admin: Address, chain_id: u32, enabled: bool)` | The authorized admin enables or disables a registered chain. |

### Bridge `ChainConfig` payload type

The `config` field in `BR_CH_ADD` and `BR_CH_UPD` is the contract's `ChainConfig` struct:

| Field | Type | Meaning |
|---|---|---|
| `name` | `Symbol` | Short chain label used by dashboards |
| `enabled` | `bool` | Whether transfers to/from the chain are enabled |
| `min_amount`, `max_amount` | `i128` | Inclusive transfer amount bounds |
| `required_confirmations` | `u32` | Minimum source-chain confirmations required from relayers |
| `window_secs` | `u64` | Rolling outflow window duration in seconds |
| `window_cap`, `alert_threshold` | `i128` | Maximum outflow and alert threshold for the window |
| `attestation_window_secs` | `u64` | Time allowed for a release to reach its attestation threshold |
| `address_len` | `u32` | Required destination-address byte length |

**Indexer guidance:** use the event symbol as the event discriminator and decode the data tuple according to the exact event row above. Do not expect `chain_id`, `nonce`, or `swap_id` to be additional topics; they are data fields for these Bridge events. Treat `BR_ALERT` as an alert signal rather than a release event, and use `BR_REL` as the authoritative successful-release notification.

## Insurance Pool Contract Events

The `InsurancePool` contract manages capital providers, coverage policies, and claim settlement. Each event uses the event name as its sole topic; the payload types below follow the contract's Soroban Rust definitions.

### 1. `ins_pay` — Insurance Claim Paid

Emitted after an admin approves a pending claim and the pool transfers the payout to the claimant. A partial payment still emits this event with the amount actually paid; any unpaid remainder is emitted separately as `ins_shrt`.

- **Topics**: `(Symbol("ins_pay"))`
- **Data**: `(claim_id: u64, payout: i128)`
- **Emission Conditions**: Emitted by `settle_claim` when `approve = true`, after the claim and pool statistics are updated. `payout` is the actual transfer amount and may be less than the requested claim amount.
- **Use Cases**: Reconcile claim payouts, update claimant balances, and calculate insurance loss ratios.

### 2. `ins_rej` — Insurance Claim Rejected

Emitted when an admin rejects a pending claim. The claim reservation is released and the rejected-claim counter is incremented.

- **Topics**: `(Symbol("ins_rej"))`
- **Data**: `claim_id: u64` (a scalar, not a tuple)
- **Emission Conditions**: Emitted by `settle_claim` when `approve = false`, after the claim status and pool statistics are saved.
- **Use Cases**: Track rejected claims, audit settlement decisions, and reconcile released reservations.

### 3. `ins_wdr` — Insurance Capital Withdrawn

Emitted after a provider's shares are burned and the provider receives their pro-rata withdrawal from unreserved pool assets.

- **Topics**: `(Symbol("ins_wdr"))`
- **Data**: `(provider: Address, amount: i128, shares: i128)`
- **Emission Conditions**: Emitted by `withdraw_capital` after the provider's share balance and pool totals are updated and the token transfer succeeds.
- **Use Cases**: Reconcile capital outflows, track provider withdrawals, and update pool liquidity analytics.

## EngineerBond Contract Events

The `EngineerBond` contract holds engineer performance bonds. Its events are listed below.
Pause and unpause also emit events, so an indexer can alert when the contract is halted.

| Symbol | Emitted by | Topics | Data |
|--------|------------|--------|------|
| `bond_post` | `post_bond` | `(Symbol("bond_post"))` | `(engineer: Address, amount: i128)` |
| `bond_slsh` | `slash` | `(Symbol("bond_slsh"))` | `(engineer: Address, amount: i128)` |
| `bond_wdrw` | `withdraw_bond` | `(Symbol("bond_wdrw"))` | `(engineer: Address, amount: i128)` |
| `disp_opn` | `open_dispute` | `(Symbol("disp_opn"))` | `(engineer: Address, dispute_id: u32, admin: Address, reason: String, evidence_hash: BytesN<32>, claimed_amount: i128)` |
| `bond_disp` | `resolve_dispute` | `(Symbol("bond_disp"))` | `(engineer: Address, dispute_id: u32, outcome: DisputeOutcome)` |
| `bond_trnc` | history cap reached on any write | `(Symbol("bond_trnc"))` | `(engineer: Address, dropped_kind: EventKind)` |
| `perf_cnt` | `open_performance_dispute` | `(Symbol("perf_cnt"))` | `(engineer: Address, dispute_id: u32, entry_index: u32, reason: String, evidence_hash: BytesN<32>)` |
| `bond_pau` | `pause` | `(Symbol("bond_pau"))` | `(admin: Address, timestamp: u64)` |
| `bond_unp` | `unpause` | `(Symbol("bond_unp"))` | `(admin: Address, timestamp: u64)` |

Each event's topic is only its symbol. The engineer address is in the data, so filter on the
symbol and then read the engineer from the data. The `bond_trnc` event fires when a write drops
the oldest history entry.

### Decoding bond history

`get_history` and `get_history_page` return `BondEvent` entries, oldest first. Each entry has:

| Field | Type | Meaning |
|-------|------|---------|
| `schema_version` | `u32` | Layout version of this entry. Currently `1`. |
| `kind` | `EventKind` | What happened. See the table below. |
| `amount` | `i128` | Token amount for `Posted`, `Slashed` and `Withdrawn`. `0` otherwise. |
| `timestamp` | `u64` | Ledger timestamp when the entry was recorded. |

`EventKind` values are fixed `u32` discriminants: `Posted = 0`, `Slashed = 1`, `Withdrawn = 2`,
`GoodJob = 3`, `PoorJob = 4`, `DisputeOpened = 5`, `DisputeResolved = 6`, `DisputeTimedOut = 7`.

Decoding rules:

1. Read `schema_version` before reading any other field. Choose the decoder from that value.
2. Version `1` is the layout above. Treat an unknown `kind` as unknown data, not as an error.
   Newer kinds may be added later under a new schema version.
3. Entries are never rewritten. An entry keeps the `schema_version` it was written with, so
   old and new entries can sit in the same history. Do not assume one version per engineer.
4. `DisputeOpened` entries do not say who opened the dispute. Read `get_dispute` for
   `opened_by`. An engineer dispute has `opened_by` equal to the engineer and a non-empty
   `contested_entry`. An admin dispute has an empty `contested_entry`. The `perf_cnt` event
   marks an engineer dispute when it is opened.
5. `get_history_dropped` counts entries removed by the 50-entry cap. Entries removed this way
   are gone from history, so a complete index must be built from `bond_*` events, not from
   history alone.
## Governance Contract Events

The `Governance` contract emits events for voting shares, proposals, votes, and the treasury. Topics are a fixed symbol, optionally followed by an entity key. The data is a tuple unless noted. Symbols are the `symbol_short!` values from `contracts/governance/src/lib.rs`.

Every write to the governance configuration or the parameter store emits an event that carries the value before and after the write. Indexers can rebuild the parameter and configuration history from these events alone, without reading contract state at each ledger.

### 1. `GOV_MINT` — Voting Shares Minted

- **Topics**: `(Symbol("GOV_MINT"), holder: Address)`
- **Data**: `(admin: Address, amount: u64, new_total: u64)`; `new_total` is the updated total share supply.
- **Emission Conditions**: Emitted by `mint_shares` after the holder's balance and total supply are updated.
- **Use Cases**: Track the share register and total supply.

### 2. `GOV_XFER` — Voting Shares Transferred

- **Topics**: `(Symbol("GOV_XFER"),)`
- **Data**: `(from: Address, to: Address, amount: u64)`
- **Emission Conditions**: Emitted by `transfer_shares` after both balances are updated.
- **Use Cases**: Reconstruct each holder's share balance and its history.

### 3. `GOV_PROP` — Proposal Created

- **Topics**: `(Symbol("GOV_PROP"), proposal_id: u64)`
- **Data**: `(proposer: Address, voting_ends_at: u64)`
- **Emission Conditions**: Emitted by `create_proposal` after the proposal is stored.
- **Use Cases**: Index proposals and their voting deadlines.

### 4. `GOV_VOTE` — Vote Cast

- **Topics**: `(Symbol("GOV_VOTE"), proposal_id: u64)`
- **Data**: `(voter: Address, support: bool, weight: u64)`
- **Emission Conditions**: Emitted by `vote`. `weight` is the voter's balance at proposal creation. A voter appears at most once per proposal.
- **Use Cases**: Tally votes live, and audit turnout against quorum.

### 5. `GOV_FIN` — Proposal Finalized

- **Topics**: `(Symbol("GOV_FIN"), proposal_id: u64)`
- **Data**: `(status: ProposalStatus,)`, one of `Passed`, `Rejected`, or `NoQuorum`.
- **Emission Conditions**: Emitted by `finalize_proposal` once the voting period has ended, or by `create_proposal` while finalizing an older expired voting period to free a proposal slot.
- **Use Cases**: Track outcomes and decide which proposals are ready to execute.

### 6. `GOV_EXEC` — Proposal Executed

- **Topics**: `(Symbol("GOV_EXEC"), proposal_id: u64)`
- **Data**: `(executed_at: u64,)`, the ledger timestamp of execution.
- **Emission Conditions**: Emitted by `execute_proposal` after the proposal's action is applied. `GOV_CFG`, `GOV_PARM`, or `GOV_FUND` (with the proposal id as topic) is emitted just before it, depending on the kind.
- **Use Cases**: Mark proposals as executed. Join with the change events below for the full picture.

### 7. `GOV_FUND` — Treasury Credit and Funding Grant

Two events share this symbol. Their topics differ:

- **Treasury credit**: `(Symbol("GOV_FUND"),)`, data `(admin: Address, amount: u64)`. Emitted by `fund_treasury`.
- **Funding grant**: `(Symbol("GOV_FUND"), proposal_id: u64)`, data `(recipient: Address, amount: u64)`. Emitted by `execute_proposal` for a `Funding` proposal.

- **Use Cases**: Track treasury inflows and grants paid out. The treasury token has already moved when this event is emitted (issue #2117): `fund_treasury` transfers it from the admin into the contract, and a funding grant transfers it from the contract to the recipient.

### 8. `GOV_CFG` — Governance Configuration Changed

- **Topics**: `(Symbol("GOV_CFG"),)`
- **Data**: `(proposal_id: Option<u64>, before: Option<GovernanceConfig>, after: GovernanceConfig)`
- **Emission Conditions**: Emitted by `initialize`, which sets `proposal_id` and `before` to `None`. Also emitted by `execute_proposal` for a `Config` proposal, with `proposal_id` set and `before` holding the configuration that was replaced.
- **Use Cases**: Reconstruct the governance settings in force at any point in time.

### 9. `GOV_PARM` — Platform Parameter Changed

- **Topics**: `(Symbol("GOV_PARM"), name: Symbol)`
- **Data**: `(proposal_id: u64, before: Option<u64>, after: u64)`
- **Emission Conditions**: Emitted by `execute_proposal` for a `Parameter` proposal. `before` is `None` if the parameter had never been set.
- **Use Cases**: Track the value history of each governable parameter (`FEE_BPS`, `SLASH_BPS`, `HEARTBEAT`), with the proposal that changed it.

### 10. `GOV_CNCL` — Passed Proposal Cancelled

- **Topics**: `(Symbol("GOV_CNCL"), proposal_id: u64)`
- **Data**: `(signers: Vec<Address>, reason: String)`. `signers` are the guardians who authorized the cancellation, and `reason` is the required, non-empty explanation.
- **Emission Conditions**: Emitted by `cancel_passed_proposal` after the proposal's status is set to `Cancelled`. Only proposals in the `Passed` state can be cancelled, so a cancelled proposal is never executed.
- **Use Cases**: Alert on emergency cancellations, and record the reason and the guardians who approved it.

---

### Governance payload types

Source: [`contracts/governance/src/lib.rs`](../contracts/governance/src/lib.rs).
`GovernanceConfig` is a Soroban `#[contracttype]` struct with these fields:

| Field | Type |
| --- | --- |
| `voting_period_secs` | `u64` |
| `quorum_bps` | `u32` |
| `approval_threshold_bps` | `u32` |
| `min_proposal_shares` | `u64` |
| `execution_delay_secs` | `u64` |
| `execution_window_secs` | `u64` |

`ProposalStatus` is the contract's integer enum: `Active = 0`, `Passed = 1`,
`Rejected = 2`, `NoQuorum = 3`, `Executed = 4`, `Cancelled = 5`. `GOV_FIN` emits
only the finalization outcomes `Passed`, `Rejected`, or `NoQuorum`, wrapped in a
one-element tuple. `GOV_EXEC` likewise wraps its timestamp in a one-element tuple.
Amounts and voting shares are `u64`; timestamps and durations are seconds.

---

## Timestamping Contract Events

Source: [`contracts/timestamping/src/lib.rs`](../contracts/timestamping/src/lib.rs).
These seven topics belong to the standalone timestamping contract; the lifecycle
contract has a separate timestamp integration and its own topics.

| Event | Complete topic tuple | Data type | Emission condition |
| --- | --- | --- | --- |
| `TSA_ADD` | `(Symbol("TSA_ADD"),)` | `key: BytesN<32>` | `add_authority` registers a new authority |
| `TSA_REN` | `(Symbol("TSA_REN"),)` | `key: BytesN<32>` | `renew_authority` extends an active authority |
| `TSA_REV` | `(Symbol("TSA_REV"),)` | `key: BytesN<32>` | `revoke_authority` records revocation |
| `TSA_RST` | `(Symbol("TSA_RST"),)` | `key: BytesN<32>` | `reinstate_authority` restores a revoked authority |
| `TS_NEW` | `(Symbol("TS_NEW"), record_id: u64)` | `timestamp: u64` | `submit_timestamp` stores the accepted creation time |
| `TS_REN` | `(Symbol("TS_REN"), record_id: u64)` | `timestamp: u64` | `renew_timestamp` stores a later accepted attestation |
| `TS_PRUNE` | `(Symbol("TS_PRUNE"), record_id: u64)` | `expires_at: u64` | `prune_record` removes an expired record after its grace period |

Data in this table is a **scalar**, not a one-element tuple. Authority event data
contains the public key, not the `AuthorityEvent` history struct. Query authority
history for `action`, `at`, and `valid_until`. Record event timestamps are Unix
seconds; `TS_NEW`/`TS_REN` carry the attested time, while `TS_PRUNE` carries the
stored expiry rather than the pruning ledger time. These events do not include
the record hash or signature. Initialization and configuration setters do not
emit additional timestamping events at this revision.

---

## Emitted Topic Inventory

This contract-scoped inventory lists literal first-topic symbols found in production
publish calls. It also covers contracts not yet described by the detailed sections
above; it is a topic index, not a claim that every payload schema has been audited.
The timestamping and governance schemas above are checked against their current source.

Run `python3 scripts/check_event_reference.py` from the repository root, or invoke
the script by its path and supply `--root <checkout>`. CI runs this check and its regression tests. A new or renamed
topic must be added under its emitting contract below and its payload documented
in the relevant section. Mentioning a symbol under a different contract does not count.

The dependency-free checker reads `contracts/*/src/**/*.rs`, skips test files and
`#[cfg(test)]` items, and handles literal symbols, Symbol constants, and simple
literal `if/else` topic selections. Unrecognized publish expressions fail the
check instead of being silently omitted. This is a source inventory, not a Rust
parser or a payload-type checker: compiler checks and payload review remain required.
Macro-generated emissions and future event APIs require extending the checker.

Baseline limitation (source revision `a6a7e73`): lifecycle contains seven undefined
topic identifiers: `EVENT_WEIGHT_SET`, `EVENT_RETIREMENT_INIT`,
`EVENT_RETIREMENT_CONF`, `EVENT_RETIREMENT_CANC`, `EVENT_COORD_TASK_CREATE`,
`EVENT_COORD_TASK_DONE`, and `EVENT_SEASONAL_ADJ`. Their wire values cannot be
derived; the checker has exact file-scoped exceptions, not guessed event names.
Once a constant is defined, its resolved symbol is checked normally. Other
unresolved identifiers fail. Lifecycle also has unbalanced source/test blocks;
an unclosed test-only item is excluded through end-of-file. This check cannot
establish that those contracts compile, and does not repair these baseline defects.

| Contract directory | Emitted first-topic symbols |
| --- | --- |
| `asset-nft` | `nft_expd`, `nft_list`, `nft_mint`, `nft_pause`, `nft_royl`, `nft_sale`, `nft_sync`, `nft_trunc`, `nft_unlst`, `nft_unpse`, `nft_xfer` |
| `asset-registry` | `ACT_PROP`, `ADD_TYPE`, `ADMIN_SET`, `ADM_AUD`, `ADM_CNCL`, `BATCH_REG`, `BUNDL_REG`, `COND_SET`, `DECOMM`, `DEPR`, `DEPR_EXEC`, `DEPR_WARN`, `DEREG`, `IDX_MISS`, `LEND_SET`, `LIFE_SET`, `LOCK`, `MAINT_END`, `MNT_START`, `OWN_DONE`, `OWN_EXP`, `OWN_INIT`, `PAUSED`, `POOL_CRT`, `POOL_REL`, `PROP_ADM`, `PROP_DRG`, `PROP_UPG`, `QNTM_SET`, `REG_AST`, `RESTORE`, `RM_TYPE`, `TAG_ASSET`, `TRANSFER`, `UNLOCK`, `UNPAUSED`, `UPD_META`, `UPGRADE`, `VOTE`, `XFER_EXEC`, `reg_asset` |
| `bridge` | `BR_ALERT`, `BR_CH_ADD`, `BR_CH_ENB`, `BR_CH_UPD`, `BR_OUT`, `BR_PAUSE`, `BR_REL`, `BR_RELAYS`, `BR_RESUME`, `BR_SWP_C`, `BR_SWP_N`, `BR_SWP_R` |
| `engineer-bond` | `bond_disp`, `bond_pau`, `bond_post`, `bond_slsh`, `bond_trnc`, `bond_unp`, `bond_wdrw`, `disp_opn`, `disp_tmo`, `min_set`, `perf_cnt` |
| `engineer-registry` | `ADD_SPEC`, `ADMIN_SET`, `ADM_AUD`, `ADM_CNCL`, `AVAIL_SET`, `CE_REG`, `CE_RQSET`, `CNCL_CALL`, `COI_OVR`, `GRACE_P`, `ISS_ADD`, `ISS_RM`, `MNT_DONE`, `MNT_HOURS`, `MNT_START`, `ON_CALL`, `PAUSED`, `PROP_ADM`, `PROP_RVK`, `PROP_UPG`, `QUAL_BON`, `REG_ENG`, `REV_CRED`, `RM_SPEC`, `RNW_CRED`, `SUSP_ENG`, `SVC_AREA`, `UNPAUSED`, `UPGRADE` |
| `governance` | `GOV_CFG`, `GOV_CNCL`, `GOV_EXEC`, `GOV_FIN`, `GOV_FUND`, `GOV_MINT`, `GOV_PARM`, `GOV_PROP`, `GOV_VOTE`, `GOV_XFER` |
| `incident-management` | `inc_act`, `inc_actn`, `inc_open`, `inc_pm`, `inc_reop`, `inc_sev`, `inc_stat` |
| `insurance-pool` | `ins_clm`, `ins_dep`, `ins_pau`, `ins_pay`, `ins_pol`, `ins_prm`, `ins_rej`, `ins_rel`, `ins_shrt`, `ins_trm`, `ins_unp`, `ins_wdr` |
| `lending` | `INIT`, `PAUSED`, `UNPAUSED`, `asrg_set`, `ins_clm`, `ins_reg`, `lien_cr`, `lien_rl`, `life_set`, `loan_rep`, `loan_req`, `loan_sls`, `ltv_adj`, `ltv_set`, `mkt_upd`, `oracl_set`, `rest_ac`, `rest_pr`, `synd_cr`, `synd_vt`, `trsry_sl` |
| `lifecycle` | `ADMIN_SET`, `ADM_AUD`, `ADM_CNCL`, `ANOMALY`, `ANOM_STS`, `ATTST_ON`, `AUTH_CLR`, `CB_CFG`, `CFG_UPD`, `CLR_DUP`, `CONFIG_UPD`, `COST_VER`, `CRIT_MNT`, `DECAY`, `DECOMM`, `DEG_CRV`, `DISPUTE`, `DISP_OPEN`, `DISP_RES`, `ESG_IMP`, `EVIDENCE`, `EXT_SCR`, `FORCED_SC`, `HLTH_SNP`, `INCIDENT`, `INIT`, `MAINT`, `MAINT_ALRT`, `MARK_DUP`, `MNT_ATTEST`, `MNT_COMPACT`, `MNT_CORR`, `MNT_SIG`, `PAUSED`, `PEER_GRP`, `PROP_ADM`, `PROP_AST`, `PROP_ENG`, `PROP_PAUSE`, `PROP_RVK`, `PROP_UNPAUSE`, `PROP_UPG`, `PROV_REG`, `PROV_RM`, `PRUNE`, `PRUNED`, `PURGE`, `RATE_LIM`, `RECONSTR`, `RECUR_EXEC`, `RECUR_SCH`, `REG_AST`, `REG_ENG`, `REG_STD`, `REP_UPD`, `REVOKE_AUTH`, `RST_SCR`, `RVK_ENG`, `SCR_WT`, `SET_ELIG`, `SET_NOTES`, `SET_QRUM`, `SUB_UPD`, `TASK_GRP`, `TASK_SOON`, `TSA_REG`, `TSA_REV`, `TSK_WT`, `TS_ISSUE`, `TS_RENEW`, `UNPAUSED`, `UNSUB_UPD`, `UPD_ENGH`, `UPD_MAX`, `UPD_NOTES`, `UPD_RATE`, `UPD_SNAP`, `UPGRADE`, `USR_RATE`, `WT_EXEC`, `WT_PROP`, `XFER`, `maint` |
| `marketplace` | `AUC_BID`, `AUC_BOND`, `AUC_COMM`, `AUC_DISP`, `AUC_FIN`, `AUC_FORF`, `AUC_NEW`, `AUC_REJ`, `AUC_REV`, `AUC_RSLV`, `PRC_CFG`, `PRC_UPD` |
| `mobile-api` | `CHANGE`, `CLI_DEREG`, `CLI_REG`, `CLI_SUSP`, `GAP`, `PAUSED`, `RATE_SET`, `SUB`, `SUB_ADD`, `SUB_DEL`, `UNPAUSED`, `UNSUB` |
| `timestamping` | `TSA_ADD`, `TSA_REN`, `TSA_REV`, `TSA_RST`, `TS_NEW`, `TS_PRUNE`, `TS_REN` |
| `zk-privacy` | `COLL_BEG`, `COLL_ZK`, `MAINT_ZK`, `ROSTER` |

---

## Parsing Event Data

### TypeScript Parsing Example

Using `@stellar/stellar-sdk` and `SorobanRpc`:

```typescript
import {
  SorobanRpc,
  scValToNative,
  xdr
} from "@stellar/stellar-sdk";

const server = new SorobanRpc.Server("https://soroban-testnet.stellar.org");

async function parseContractEvents(contractId: string, startLedger: number) {
  const response = await server.getEvents({
    startLedger,
    filters: [
      {
        type: "contract",
        contractIds: [contractId],
      },
    ],
  });

  for (const event of response.events) {
    const topics = event.topic.map((t) => scValToNative(xdr.ScVal.fromXDR(t, "base64")));
    const data = scValToNative(xdr.ScVal.fromXDR(event.value, "base64"));
    
    const eventType = topics[0]; // e.g., "LIEN_REC" or "MAINT_SUB"

    switch (eventType) {
      case "LIEN_REC": {
        const assetId = topics[1];
        const [lender, loanId, amount] = data;
        console.log(`Lien Recorded -> Asset: ${assetId}, Lender: ${lender}, Loan ID: ${loanId}, Amount: ${amount}`);
        break;
      }
      case "MAINT_SUB": {
        const assetId = topics[1];
        const [engineer, taskType, scoreImpact, timestamp] = data;
        console.log(`Maintenance Logged -> Asset: ${assetId}, Engineer: ${engineer}, Task: ${taskType}, Impact: +${scoreImpact}`);
        break;
      }
      case "LOAN_SLASH": {
        const borrower = topics[1];
        const [borrowerAddr, slashedAmount] = data;
        console.warn(`DEFAULT ALERT -> Borrower ${borrower} defaulted! Slashed amount: ${slashedAmount}`);
        break;
      }
      default:
        console.log(`Event: ${eventType}`, topics, data);
    }
  }
}
```

---

### Rust Event Parsing Example

For Rust indexers or test suites inspecting `env.events().all()`:

```rust
use soroban_sdk::{Env, Symbol, SymbolShort, Val, Vec};

pub fn parse_lien_recorded_event(env: &Env, event_topics: Vec<Val>, event_data: Val) {
    let topic_symbol: Symbol = event_topics.get(0).unwrap().into_val(env);
    
    if topic_symbol == Symbol::new(env, "LIEN_REC") {
        let asset_id: u64 = event_topics.get(1).unwrap().into_val(env);
        
        // Data contains tuple: (Address, u64, u64)
        let (lender, loan_id, amount): (soroban_sdk::Address, u64, u64) = 
            event_data.into_val(env);

        println!("Recorded lien on asset {} for lender {:?}, loan {}, amount {}", 
            asset_id, lender, loan_id, amount);
    }
}
```

---

## Subscription & Indexing Strategies

### 1. RPC Polling (`getEvents`)
- Query `getEvents` every 5 seconds using `startLedger`.
- Maintain a local checkpoint table storing the last processed ledger sequence number.
- Handle re-orgs by indexing 6 ledgers behind current tip (`latestLedger - 6`).

### 2. Multi-Contract Filtering
To monitor the entire Mainstay ecosystem, configure topic-level filters for:
- `AssetRegistry` Contract ID
- `EngineerRegistry` Contract ID
- `Lifecycle` Contract ID
- `Lending` Contract ID

### 3. Event Deduplication
Always key off `(ledger, txHash, eventIndex)` to ensure idempotency in event consumers and relational database writes.
