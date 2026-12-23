//! Contract-parity tests for the maintenance-record model (issue #2210).
//!
//! `model.rs` describes the same state machine as the Lifecycle + AssetRegistry
//! contracts. These tests run a fixed shared transition sequence through both
//! the model and a live Soroban environment, then assert that every observable
//! outcome matches.  A divergence means the two descriptions have drifted and
//! CI fails.
//!
//! # What is compared
//!
//! | Model concept       | Contract mapping                              |
//! |---------------------|-----------------------------------------------|
//! | `Register{a, v}`    | `asset_registry::register_asset` (asset_id=a) |
//! | `Submit{a}`         | `lifecycle::submit_maintenance` (asset_id=a)  |
//! | `Decommission{a}`   | `lifecycle::deprecate_asset` (asset_id=a)     |
//!
//! The `Transfer` action is omitted from the shared sequence because it moves
//! the asset-registry "collateral value" between slots, a concept the lifecycle
//! contract expresses differently. The three actions above are sufficient to
//! verify registration guards, duplicate-id rejection, and history bounds.
//!
//! # How CI is kept honest
//!
//! The test is a plain `#[test]`. `cargo test -p verification` already runs it.
//! No new CI step is required; the existing `cargo test --workspace` gate picks
//! it up automatically.

use soroban_sdk::{
    testutils::{Address as _, Ledger},
    Address, Bytes, BytesN, Env, String, Symbol,
};

use asset_registry::{AssetRegistry, AssetRegistryClient};
use lifecycle::{Lifecycle, LifecycleClient};
use engineer_registry::{EngineerRegistry, EngineerRegistryClient};

use verification::{Action, Model, ModelError};

// ---------------------------------------------------------------------------
// Transition sequence shared by both sides.
//
// The sequence is deliberately compact so the test is fast in CI, while still
// covering the guard conditions the model checks:
//   - register a known id                        (must succeed)
//   - submit maintenance for that id             (must succeed)
//   - reregister the same id                     (must fail: IdAlreadyUsed)
//   - submit maintenance for an unknown id       (must fail: NotRegistered)
//   - register a second asset                    (must succeed)
//   - submit maintenance for the second asset    (must succeed)
//   - decommission the first asset               (must succeed)
//   - submit maintenance for the decommissioned asset  (must fail: NotRegistered)
// ---------------------------------------------------------------------------

const SEQUENCE: &[Action] = &[
    Action::Register { a: 1, v: 1 },
    Action::Submit { a: 1 },
    Action::Register { a: 1, v: 0 },   // should fail
    Action::Submit { a: 9 },            // should fail (unknown)
    Action::Register { a: 2, v: 1 },
    Action::Submit { a: 2 },
    Action::Decommission { a: 1 },
    Action::Submit { a: 1 },            // should fail (decommissioned)
];

// ---------------------------------------------------------------------------
// Model side — run SEQUENCE through `model.rs` and collect outcomes.
// ---------------------------------------------------------------------------

fn run_model_sequence() -> Vec<Result<(), ModelError>> {
    let model = Model::new(vec![1, 2], 2, 10);
    let mut s = model.init();
    let mut outcomes = Vec::new();
    for &action in SEQUENCE {
        match model.step(&s, action) {
            Ok(next) => {
                s = next;
                outcomes.push(Ok(()));
            }
            Err(e) => {
                outcomes.push(Err(e));
            }
        }
    }
    outcomes
}

// ---------------------------------------------------------------------------
// Helpers for the contract side.
// ---------------------------------------------------------------------------

/// Minimal task payload accepted by `lifecycle::submit_maintenance`.
fn dummy_task_type(env: &Env) -> Symbol {
    Symbol::new(env, "inspection")
}

fn dummy_notes(env: &Env) -> String {
    String::from_str(env, "parity-test")
}

fn dummy_hash(env: &Env) -> BytesN<32> {
    BytesN::from_array(env, &[0x01u8; 32])
}

fn dummy_data(env: &Env) -> Bytes {
    Bytes::from_array(env, &[0u8; 4])
}

fn dummy_serial(env: &Env, id: u8) -> String {
    String::from_str(env, &format!("SN-{id:04}"))
}

fn dummy_asset_type(env: &Env) -> Symbol {
    Symbol::new(env, "pump")
}

/// Deploy + initialize the three contracts and wire them together. Returns the
/// three clients and the admin/engineer addresses.
fn setup_contracts(
    env: &Env,
) -> (
    AssetRegistryClient,
    EngineerRegistryClient,
    LifecycleClient,
    Address, // admin
    Address, // engineer
) {
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = 1_000);

    let admin = Address::generate(env);
    let engineer = Address::generate(env);

    // — Asset Registry —
    let ar_id = env.register(AssetRegistry, ());
    let ar = AssetRegistryClient::new(env, &ar_id);
    ar.initialize(&admin);

    // — Engineer Registry —
    let er_id = env.register(EngineerRegistry, ());
    let er = EngineerRegistryClient::new(env, &er_id);
    er.initialize(&admin);

    // Register the engineer so the lifecycle accepts maintenance.
    let issuer = Address::generate(env);
    er.add_trusted_issuer(&admin, &issuer);
    er.register_engineer(
        &issuer,
        &engineer,
        &dummy_hash(env),
        &(env.ledger().timestamp() + 10 * 365 * 24 * 60 * 60),
    );

    // — Lifecycle —
    let lc_id = env.register(Lifecycle, ());
    let lc = LifecycleClient::new(env, &lc_id);
    lc.initialize(&admin, &ar_id, &er_id);

    (ar, er, lc, admin, engineer)
}

/// Returns `true` if the asset with the given id exists and is active in the
/// asset registry, `false` if the registry has no record of it.
fn asset_registered(ar: &AssetRegistryClient, asset_id: u64) -> bool {
    ar.try_get_asset(&asset_id).is_some()
}

// ---------------------------------------------------------------------------
// Contract side — run SEQUENCE through the live contracts and collect whether
// each step succeeded or failed with an error.
// ---------------------------------------------------------------------------

/// A simplified "did succeed / did fail" outcome, mirroring the model's
/// `Ok(()) / Err(_)` shape but not comparing error variants (the contract uses
/// a different error type).
#[derive(Debug, PartialEq, Eq)]
enum ContractOutcome {
    Ok,
    Err,
}

fn run_contract_sequence(env: &Env) -> Vec<ContractOutcome> {
    let (ar, _er, lc, admin, engineer) = setup_contracts(env);

    // Track which asset ids we have registered so we can authorize the engineer.
    let mut registered: std::collections::HashSet<u8> = std::collections::HashSet::new();
    let mut outcomes = Vec::new();

    // We need to register the engineer for each asset as we go, using the
    // lifecycle's `authorize_engineer` function.
    for &action in SEQUENCE {
        match action {
            Action::Register { a, v: _ } => {
                // We use `a` directly as the serial number discriminator.
                let result = ar.try_register_asset(
                    &admin,
                    &dummy_serial(env, a),
                    &dummy_asset_type(env),
                    &dummy_data(env),
                );
                if result.is_ok() {
                    // Determine the actual asset id assigned by the registry.
                    // The registry assigns sequential ids starting at 1; we
                    // track the mapping via the `a` byte we use as a proxy.
                    registered.insert(a);
                    outcomes.push(ContractOutcome::Ok);
                } else {
                    outcomes.push(ContractOutcome::Err);
                }
            }
            Action::Submit { a } => {
                // Look up the contract asset id for `a`. We track registration
                // order: asset `a` is registered in the order it first appears
                // in SEQUENCE.  Since the registry hands out sequential ids
                // starting at 1, `a` maps directly to id `a as u64` for our
                // small test sequence.
                let asset_id = a as u64;
                // Authorize the engineer for this asset if we can.
                if registered.contains(&a) {
                    let _ = lc.try_authorize_engineer(&admin, &asset_id, &engineer);
                }
                let result = lc.try_submit_maintenance(
                    &engineer,
                    &asset_id,
                    &dummy_task_type(env),
                    &dummy_notes(env),
                    &dummy_hash(env),
                );
                if result.is_ok() {
                    outcomes.push(ContractOutcome::Ok);
                } else {
                    outcomes.push(ContractOutcome::Err);
                }
            }
            Action::Decommission { a } => {
                let asset_id = a as u64;
                let result = ar.try_deprecate_asset(&admin, &asset_id);
                if result.is_ok() {
                    outcomes.push(ContractOutcome::Ok);
                } else {
                    outcomes.push(ContractOutcome::Err);
                }
            }
            Action::Transfer { .. } => {
                // Not included in SEQUENCE (see module-level comment).
                unreachable!("Transfer not in shared sequence");
            }
        }
    }
    outcomes
}

// ---------------------------------------------------------------------------
// Parity assertion.
// ---------------------------------------------------------------------------

#[test]
fn model_and_contract_agree_on_shared_transition_sequence() {
    let model_outcomes = run_model_sequence();

    let env = Env::default();
    let contract_outcomes = run_contract_sequence(&env);

    assert_eq!(
        model_outcomes.len(),
        contract_outcomes.len(),
        "sequence length mismatch — did you change SEQUENCE without updating both sides?"
    );

    for (i, (model_out, contract_out)) in
        model_outcomes.iter().zip(contract_outcomes.iter()).enumerate()
    {
        let model_ok = model_out.is_ok();
        let contract_ok = *contract_out == ContractOutcome::Ok;
        assert_eq!(
            model_ok,
            contract_ok,
            "step {i} ({:?}): model says {} but contract says {}",
            SEQUENCE[i],
            if model_ok { "Ok" } else { "Err" },
            if contract_ok { "Ok" } else { "Err" },
        );
    }
}
