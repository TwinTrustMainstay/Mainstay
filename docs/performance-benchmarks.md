# Performance Benchmarks

> **Last updated:** 2026-12-02 · **Doc version:** 0.2.0

This document records performance baselines for collateral scoring, batch asset registration, search queries, bridge attestations, marketplace auction finalization, and insurance claim settlement. Benchmarks are implemented using [Criterion.rs](https://github.com/bheisler/criterion.rs) in the `benches/` directory.

For operator guidance on limits, batching, pagination, and before/after measurement, see the [performance tuning guide](performance-tuning-guide.md).

## Running Benchmarks

Run the complete benchmark suite:

```bash
cargo bench --manifest-path benches/Cargo.toml
```

Run an individual benchmark:

```bash
cargo bench --manifest-path benches/Cargo.toml --bench collateral_bench
cargo bench --manifest-path benches/Cargo.toml --bench batch_registration_bench
cargo bench --manifest-path benches/Cargo.toml --bench search_bench
cargo bench --manifest-path benches/Cargo.toml --bench bridge_bench
cargo bench --manifest-path benches/Cargo.toml --bench marketplace_bench
cargo bench --manifest-path benches/Cargo.toml --bench insurance_bench
cargo bench --manifest-path benches/Cargo.toml --bench timestamping_governance_bench
```

## Baseline Results

*Median values are intentionally marked pending until the suite is run on a documented machine. Do not treat setup-inclusive wall-clock timings or estimates as measured contract performance. Criterion's generated reports under `target/criterion/` are the source for the median values.*

### 1. `get_collateral_score` — History Size Scaling

| History Size | Median Time | Notes |
|---|---|---|
| 10 records | *pending* | Linear scan over 10 records; negligible |
| 100 records | *pending* | Linear scan over 100 records; modest |
| 1000 records | *pending* | O(n) scan over full history; dominant cost |

**Observation:** `compute_decay` performs a linear pass over the full maintenance history per call. For assets with large histories, this becomes the bottleneck. Potential optimizations include maintaining a running accumulated score that only applies incremental decay on each call, avoiding the O(n) scan entirely.

### 2. `batch_register_assets` — Batch Size Scaling

| Batch Size | Median Time | Notes |
|---|---|---|
| 1 | *pending* | Single asset; baseline overhead |
| 10 | *pending* | Small fleet deployment |
| 25 | *pending* | Medium fleet |
| 50 (MAX_BATCH_SIZE) | *pending* | Max permitted; upper bound |

**Observation:** The batch path performs per-asset dedup checks and storage writes. Serial-number dedup requires a sha256 hash per asset (cost scales linearly). TTL extension per storage key also adds up.

### 3. Search Queries — Result Set Scaling

| Query | Dataset Size | Median Time | Notes |
|---|---|---|---|
| No filter (all types) | 1000 assets | *pending* | Full scan with 100-result cap |
| Single type filter | ~200 matched | *pending* | Type-indexed lookup; sub-linear |
| `get_assets_by_owner` | 50 owned | *pending* | Owner-indexed; direct read |

**Observation:** Filtered queries benefit from type/owner indexes. Unfiltered full scans are capped at 100 results by `SearchPage`, preventing unbounded return data.

### 4. Bridge — `attest_release` Threshold Completion

| Scenario | Median Time | Notes |
|---|---|---|
| Second attestation, 2-of-2 relayer threshold | *pending* | Includes pending-release load, approval update, confirmation check, outflow accounting, and token payout; fixture setup is excluded from the timed iteration |

Benchmark: `bridge_bench`.

### 5. Marketplace — `finalize_auction`

| Scenario | Median Time | Notes |
|---|---|---|
| Open auction with 100 bids | *pending* | Maximum bid set; filters eligible engineers and selects the lowest-price winner; fixture setup is excluded from the timed iteration |

Benchmark: `marketplace_bench`.

### 6. Insurance — `settle_claim`

| Scenario | Median Time | Notes |
|---|---|---|
| Approved claim with full payout | *pending* | Includes reservation release, policy/statistics updates, claim persistence, and token transfer; fixture setup is excluded from the timed iteration |

Benchmark: `insurance_bench`.

### 7. Timestamping — `submit_timestamp` and `renew_timestamp` (issue #2209)

| Scenario | Median Time | Notes |
|---|---|---|
| `submit_timestamp` — single record creation | *pending* | One Ed25519 verification + one persistent write + TTL extension; overhead is dominated by the host-side signature check |
| `renew_timestamp` — final renewal slot (`MAX_RENEWALS_PER_RECORD - 1` = 99 prior renewals) | *pending* | Reads the full renewal vector before appending; vector is at its largest, so this is the worst-case path |

Benchmark: `timestamping_governance_bench`.

### 8. Governance — `vote` and `finalize_proposal` (issue #2209)

`vote` scans the existing `Votes(proposal_id)` vector to enforce the one-vote-per-holder rule. At `MAX_VOTES_PER_PROPOSAL` = 500 entries this is the dominant cost.

| Scenario | Median Time | Notes |
|---|---|---|
| `vote` — cast the final (500th) vote | *pending* | Duplicate-vote scan over 499 existing entries; worst case for the O(n) `Votes` lookup |
| `finalize_proposal` — 500 votes already cast | *pending* | Reads proposal, computes outcome, writes final status; no per-vote scan; cost is roughly constant |

Benchmark: `timestamping_governance_bench`.

```bash
cargo bench --manifest-path benches/Cargo.toml --bench timestamping_governance_bench
```

## Measurement Environment

| Field | Value |
|---|---|
| Host CPU | *record when benchmarks are run* |
| Operating system | *record when benchmarks are run* |
| Rust toolchain | *record when benchmarks are run* |
| Soroban SDK | 22.0.0 |
| Criterion | 0.5 |

## Optimization Opportunities

1. **Score caching**: Store pre-computed collateral score and only recompute on-demand with incremental decay. Currently every `get_collateral_score` scans the full maintenance history.
2. **Batch write amortization**: Group TTL extensions into a single batch write where the SDK supports it, rather than extending each key individually.
3. **Search result caching**: Index maintenance timestamps to avoid linear scans in `search_assets` with `SortOrder::ByMaintenanceDate`.

## Regressions

| Date | Change | Impact | Mitigation |
|---|---|---|---|
| — | — | — | — |

*Add entries when a code change causes a statistically significant regression (>10% slower) in any benchmark.*
