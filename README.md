# Mainstay — Proof of Maintenance for Industrial Assets

[![CI](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml/badge.svg)](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml)
[![WASM Size](https://img.shields.io/badge/WASM%20size-%E2%89%A4%2051%20KB-brightgreen)](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml)
[![Clippy](https://img.shields.io/badge/clippy-passing-brightgreen)](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml)
[![rustfmt](https://img.shields.io/badge/rustfmt-passing-brightgreen)](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml)
[![cargo audit](https://img.shields.io/badge/cargo%20audit-high--severity%20gate-blue)](https://github.com/marvs8/Mainstay/actions/workflows/ci.yml)

A decentralized physical infrastructure network (DePIN) built on Stellar Soroban smart contracts, creating verifiable maintenance audit trails for heavy industrial machinery.

Mainstay solves the **Information Asymmetry** problem in asset financing — lenders don't know the true physical condition of a machine. By anchoring every maintenance event on-chain, Mainstay creates an immutable, verifiable lifecycle record that transforms industrial assets into credible DeFi collateral.

## 🎯 What is Mainstay?

Mainstay is a "digital twin" registry for heavy machinery (generators, turbines, vehicles, and other industrial assets). Each asset gets an on-chain identity whose state is updated exclusively by certified engineers — verified through a Federated Engineering credential system.

Every maintenance task is:

- **Signed** by a certified engineer with a verified on-chain credential
- **Recorded** as an immutable event on the Stellar blockchain
- **Aggregated** into a Soroban-based Life-Cycle Contract that reflects the asset's true condition

This makes Mainstay:

✅ **Trustless** (no central maintenance authority needed)  
✅ **Tamper-proof** (maintenance history cannot be altered or backdated)  
✅ **Credentialed** (only verified engineers can sign maintenance events)  
✅ **Collateral-ready** (assets with verified records qualify for DeFi lending)

## 🚀 Features

- **Asset Registry**: Register industrial assets with unique on-chain identities
- **Engineer Verification**: Federated credentialing system for certified maintenance engineers
- **Maintenance Signing**: Engineers cryptographically sign and submit maintenance records
- **Life-Cycle Contracts**: Soroban contracts that track full asset maintenance history
- **Collateral Scoring**: On-chain health score derived from verified maintenance completeness
- **DeFi Integration**: Assets with verified records usable as collateral for Stellar-based lending protocols
- **Cross-Chain Bridge**: Soroban bridge with per-chain transfer limits, token allowlists, relayer-attested inbound releases, and hashed-timelock atomic swaps
- **Maintenance Marketplace**: Dynamic maintenance pricing and open or sealed-bid auctions with credential-checked engineers and dispute handling

## 🛠️ Quick Start

### Prerequisites

- Rust (1.70+)
- Soroban CLI
- Stellar CLI

### Build

```bash
./scripts/build.sh
```

### Test

From the repository root, run the full workspace test suite:

```bash
./scripts/test.sh
```

Optional arguments are forwarded to `cargo test`, for example:

```bash
./scripts/test.sh -p lifecycle
./scripts/test.sh -p lifecycle my_test_name -- --nocapture
```

To run the dependency audit gate used by CI:

```bash
cargo install cargo-audit --locked
cargo audit
```

For offline integration clients, start the deterministic Soroban RPC mock:

```bash
python3 scripts/mock-soroban-rpc.py \
  --fixture scripts/mock-soroban-rpc-fixture.json
```

It serves `/health` and JSON-RPC requests at
`http://127.0.0.1:8000/soroban/rpc`; unconfigured methods return a JSON-RPC
`-32601` error instead of silently succeeding.

Export a JSON backup's assets for analysis:

```bash
python3 scripts/export-assets.py backups/<timestamp> --format both
```

This writes `assets.csv` and `assets.xlsx` next to the backup (or use
`--output-dir` for a separate destination).

On Windows (PowerShell):

```powershell
.\scripts\test.ps1
.\scripts\test.ps1 -p lifecycle
```

### Setup Environment

Copy the example environment file:

```bash
cp .env.example .env
```

Configure your environment variables in `.env`:

```bash
# Select a network; RPC settings are loaded from environments.toml.
STELLAR_NETWORK=testnet

# Contract addresses (after deployment)
CONTRACT_ASSET_REGISTRY=<your-contract-id>
CONTRACT_ENGINEER_REGISTRY=<your-contract-id>
CONTRACT_LIFECYCLE=<your-contract-id>

# Optional frontend network selection
VITE_STELLAR_NETWORK=testnet
```

Scripts load the selected network's RPC URL and passphrase from
`environments.toml`. Choose a different network by changing `STELLAR_NETWORK`;
set `STELLAR_RPC_URL` explicitly only to override the configured endpoint.
The example environment file also lists the backup and monitoring variables
used by the scripts.

- `testnet` — Stellar testnet
- `staging` — Pre-production validation (testnet RPC, canary-gated rollouts)
- `mainnet` — Stellar mainnet
- `futurenet` — Stellar futurenet
- `dev` — Local development (localhost RPC)
- `standalone` — Local standalone network

Each environment carries limits, timeouts, rate, logging, and canary settings.
See [Operations Infrastructure](docs/operations-infrastructure.md) for validation,
promotion diffs, and the audit trail.

Terraform network inputs are generated from the same file before planning:

```bash
python3 scripts/export-network-config.py --format terraform mainnet \
  > terraform/network.auto.tfvars.json
terraform -chdir=terraform plan
```

### Deploy to Testnet

```bash
# Configure your testnet identity first
stellar keys generate deployer --network testnet

# Deploy
./scripts/deploy_testnet.sh
```

## 📋 Examples

- [Credential Management (bash)](examples/credential_management.sh) — register, verify, renew, and revoke engineer credentials on Linux/macOS
- [Credential Management (PowerShell)](examples/credential_management.ps1) — equivalent workflow for Windows users

## 📖 Documentation

- [Architecture Overview](docs/architecture.md)
- [Asset Lifecycle](docs/asset-lifecycle.md)
- [Engineer Credentialing](docs/credentialing.md)
- [Engineer Operations](docs/engineer-operations.md)
- [Marketplace Auctions Design](docs/marketplace-auctions.md)
- [Collateral Scoring Model](docs/collateral-scoring.md)
- [Threat Model & Security](docs/threat-model.md)
- [Governance Reference](docs/governance.md)
- [Governance Operator Runbook](docs/runbooks/governance.md)
- [Data Model](docs/data-model.md)
- [API Reference (OpenAPI, Swagger UI, curl)](docs/api/README.md)
- [Performance Tuning Guide](docs/performance-tuning-guide.md)
- [FAQ](docs/faq.md)
- [Roadmap](docs/roadmap.md)

## 🎓 Smart Contract API

### Asset Registry

```rust
register_asset(asset_id, asset_type, metadata) -> u64
get_asset(asset_id) -> Asset
get_lifecycle_score(asset_id, lifecycle_contract) -> Option<u32>  # None if no maintenance history yet
```

### Engineer Registry

```rust
register_engineer(engineer_address, credential_hash, issuer)
verify_engineer(engineer_address) -> bool
revoke_credential(engineer_address)
```

### Maintenance Records

```rust
submit_maintenance(asset_id, task_type, notes, engineer_signature)
get_maintenance_history(asset_id) -> Vec<MaintenanceRecord>
get_maintenance_history_since_transfer(asset_id) -> Vec<MaintenanceRecord>
get_last_service(asset_id) -> Option<MaintenanceRecord>
```

### Collateral

```rust
get_collateral_score(asset_id) -> u32
is_collateral_eligible(asset_id) -> bool
```

### Bridge (`contracts/bridge`)

The Stellar/Soroban side of the cross-chain bridge registers destination chains, applies per-chain amount and address constraints, and restricts transfers to configured tokens. `bridge_out` locks tokens and emits a destination-chain nonce for relayers. Inbound `attest_release` calls require an M-of-N relayer threshold and sufficient source-chain confirmations before releasing tokens; replay protection and rolling outflow caps are enforced. The contract also supports hash-time-locked swaps through `create_swap`, `claim_swap`, and `refund_swap`. The EVM-side bridge is not included in this crate.

Source: [Bridge contract](contracts/bridge/src/lib.rs) · [Bridge tests](contracts/bridge/tests/bridge_tests.rs)

### Marketplace (`contracts/marketplace`)

The marketplace records supply and demand to calculate bounded dynamic maintenance prices, retains a bounded price history, and exposes a demand-elasticity estimate. Admin-created open and sealed commit/reveal auctions accept bids from engineers with valid or grace-period credentials. Auctions select winners by lowest price or highest reputation; awarded bids can be disputed within the configured window.

Source: [Marketplace contract](contracts/marketplace/src/lib.rs) · [Auction design](docs/marketplace-auctions.md)

## 🧪 Testing

Comprehensive test suite covering:

✅ Asset registration and metadata  
✅ Engineer credential issuance and verification  
✅ Maintenance record submission and signing  
✅ Life-cycle contract state transitions  
✅ Collateral score calculation  
✅ Error handling and edge cases  
✅ TTL extension verification  
✅ Paused-contract write rejection (all three contracts)  

Run tests:

```bash
cargo test
```

## ⚠️ Known Limitations

Mainstay v1 is a strong foundation, but there are several intentional constraints and current limitations that contributors and integrators should be aware of before filing issues or building integrations.

- **No partial history recovery path**: If maintenance history is pruned (via `max_history` cap or `prune_asset_history`) or partially lost due to TTL expiry, there is currently no mechanism to reconstruct or recover the missing entries. Health snapshots (`take_health_snapshot`) mitigate data loss for scoring purposes, but the raw record detail is unrecoverable once pruned. See issue [#849](https://github.com/TwinTrustMainstay/Mainstay/issues/849).

- **Hardcoded default task-type score weights**: Task type weights (e.g. `OIL_CHG` = 2, `ENGINE` = 10) have sensible defaults but the per-deployment configuration is limited to the `set_task_weight` admin call. There is no on-chain governance mechanism for weight proposals or community voting. Integrators relying on predictable scoring must pin their expected weights and monitor admin events.

- **Unbounded history growth when `max_history` is high**: A large `max_history` value means per-asset history vectors can grow to hundreds of entries, making every `submit_maintenance` call increasingly expensive in compute and storage fees. Operators running production deployments should set a conservative `max_history` (≤ 200) and use `prune_asset_history` proactively.

- ~~**Engineer authorization is not transferred automatically**~~ **Resolved**: `record_transfer` now automatically clears all `ENG_AUTH` entries for an asset on every ownership transfer, so engineers authorized by the previous owner must be explicitly re-authorized by the new owner. See issue [#1204](https://github.com/TwinTrustMainstay/Mainstay/issues/1204).

### Planned resolution timeline

- **v1.1**: Full asset transfer reconciliation in lifecycle; automatic engineer-auth invalidation on ownership change
- **v1.2**: Partial history reconstruction via health-snapshot anchoring; configurable weight governance
- **v2.0**: Scalable history indexing for large portfolios; on-chain weight proposals

## ⏱️ TTL (Time-To-Live) Strategy

Soroban persistent storage entries have a limited Time-To-Live (TTL) and will expire if not extended. To prevent silent data loss, all three contracts automatically extend the TTL of persistent storage entries after every write operation.

### TTL Configuration

- **Extension Threshold**: 518,400 ledgers (~30 days)
- **Extension Target**: 518,400 ledgers (~30 days)
- **Strategy**: Extend on every write to ensure data remains accessible

### Protected Data

**Asset Registry:**
- Asset records (asset ID → Asset struct)
- Deduplication keys (owner + metadata hash → asset ID)

**Engineer Registry:**
- Engineer credentials (address → Engineer struct)

**Lifecycle Contract:**
- Maintenance history (asset ID → Vec<MaintenanceRecord>)
- Collateral scores (asset ID → u32)

### Why This Matters

Without TTL extension, critical data could silently expire:
- Asset records would disappear, breaking the entire system
- Engineer credentials would be lost, preventing maintenance verification
- Maintenance histories would vanish, destroying the audit trail
- Collateral scores would reset to zero, invalidating DeFi collateral

The automatic TTL extension ensures that all data remains accessible as long as the contract is actively used, preventing data loss and maintaining system integrity.

For a detailed breakdown of all storage keys and our extension strategy, see [docs/ttl-strategy.md](docs/ttl-strategy.md).

## 🌍 Why This Matters

**The Problem — Information Asymmetry in Asset Financing:**

Industrial assets like generators, turbines, and heavy vehicles represent trillions of dollars in potential collateral globally. Yet lenders routinely reject or under-value these assets because there is no reliable way to verify their physical condition. Maintenance records are paper-based, easily falsified, and siloed.

**The Blockchain Solution:**

- No need for a trusted third-party inspector
- Transparent, append-only maintenance history
- Cryptographic proof that a certified engineer performed each task
- Accessible to any DeFi lender with a Stellar wallet

**Target Users:**

- Industrial asset owners seeking financing
- DeFi lenders needing verifiable collateral
- Certified maintenance engineers building on-chain reputation
- Equipment leasing and fleet management companies

## 🗺️ Roadmap

- **v1.0 (Current)**: Asset registry, engineer credentialing, basic maintenance records
- **v1.1**: Collateral scoring engine, DeFi lender API
- **v2.0**: IoT sensor integration (automated maintenance triggers)
- **v3.0**: Frontend dashboard with wallet integration
- **v4.0**: Mobile app for field engineers, multi-asset portfolio view

See [docs/roadmap.md](docs/roadmap.md) for details.

## 🛡️ Security

We take the security of Mainstay very seriously. If you discover a vulnerability, please refer to our [Security Policy](SECURITY.md) for reporting instructions.

### Dependency Vulnerability Scanning
- **Automated Scanning**: CI workflow runs `cargo audit` on every push and PR
- **Failure Handling**: Build fails if `cargo audit` finds advisories at `high` severity or above
- **Purpose**: Automatically detect known vulnerabilities in Soroban SDK and dependencies
- **Action Required**: Review and update dependencies if audit fails

### Security Best Practices
- **Regular Updates**: Keep dependencies updated to latest secure versions
- **Review Process**: All dependency changes undergo security review
- **Vulnerability Disclosure**: Report security issues through responsible disclosure

## 🤝 Contributing

We welcome contributions! Please:

1. Fork the repository
2. Create a feature branch (`git checkout -b feature/amazing-feature`)
3. Commit your changes (`git commit -m 'Add amazing feature'`)
4. Push to the branch (`git push origin feature/amazing-feature`)
5. Open a Pull Request

See our [Contributing Guidelines](CONTRIBUTING.md) for contribution instructions.

## 📄 License

This project is licensed under the MIT License — see the [LICENSE](LICENSE) file for details.

## 🙏 Acknowledgments

- [Stellar Development Foundation](https://stellar.org) for Soroban
- The global engineering community for maintaining the machines that power the world

## Handsoff notes

<!-- handsoff-issue-1263 -->
- #1263: Security: training records in engineer registry have no expiry — stale certifications remain valid indefinitely

<!-- handsoff-issue-1229 -->
- #1229: Fix: yield_bps from Config struct is never read — DEFAULT_YIELD_NUMERATOR constant is used instead

<!-- handsoff-issue-1227 -->
- #1227: Fix: loan deadline is stored but auto_slash is not implemented in lending contract
