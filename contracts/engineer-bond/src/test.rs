#![cfg(test)]

use crate::{
    DisputeOutcome, EngineerBond, EngineerBondClient, EventKind, DISPUTE_TIMEOUT_SECS,
    HISTORY_SCHEMA_VERSION, MAX_HISTORY, MAX_REASON_LEN, RECOVERY_STREAK, SLASH_EXIT_SECS,
};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token::{Client as TokenClient, StellarAssetClient},
    Address, BytesN, Env, Error, String,
};

struct Ctx<'a> {
    client: EngineerBondClient<'a>,
    token: TokenClient<'a>,
    minter: StellarAssetClient<'a>,
    admin: Address,
    treasury: Address,
    contract_id: Address,
    env: &'a Env,
}

fn setup<'a>(env: &'a Env, min_bond: i128) -> Ctx<'a> {
    env.mock_all_auths();

    let admin = Address::generate(env);
    let treasury = Address::generate(env);
    let token_admin = Address::generate(env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();

    let contract_id = env.register(EngineerBond, ());
    let client = EngineerBondClient::new(env, &contract_id);
    client.initialize(&admin, &token_id, &treasury, &min_bond);

    Ctx {
        client,
        token: TokenClient::new(env, &token_id),
        minter: StellarAssetClient::new(env, &token_id),
        admin,
        treasury,
        contract_id,
        env,
    }
}

fn funded_engineer(ctx: &Ctx, amount: i128) -> Address {
    let engineer = Address::generate(ctx.env);
    ctx.minter.mint(&engineer, &amount);
    engineer
}

fn test_reason(env: &Env) -> String {
    String::from_str(env, "missed milestone")
}

fn test_evidence(env: &Env) -> BytesN<32> {
    BytesN::from_array(env, &[7u8; 32])
}

/// Amount claimed by the dispute helpers below. Linked slashes in tests stay within it.
const TEST_CLAIM: i128 = 200;

fn open_test_dispute(ctx: &Ctx, eng: &Address) -> u32 {
    ctx.client.open_dispute(
        &ctx.admin,
        eng,
        &test_reason(ctx.env),
        &test_evidence(ctx.env),
        &TEST_CLAIM,
    )
}

#[test]
fn post_bond_locks_tokens_and_makes_engineer_bonded() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);

    assert!(!ctx.client.is_bonded(&eng));
    ctx.client.post_bond(&eng, &500);

    assert_eq!(ctx.token.balance(&eng), 500);
    assert_eq!(ctx.token.balance(&ctx.contract_id), 500);
    assert_eq!(ctx.client.get_bond(&eng).staked, 500);
    assert!(ctx.client.is_bonded(&eng));
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn post_bond_rejects_zero_amount() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &0);
}

#[test]
fn slash_moves_funds_to_treasury_and_resets_streak() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &800);
    ctx.client.record_performance(&ctx.admin, &eng, &true);
    ctx.client.record_performance(&ctx.admin, &eng, &true);

    ctx.client.slash(&ctx.admin, &eng, &300, &None);

    let bond = ctx.client.get_bond(&eng);
    assert_eq!(bond.staked, 500);
    assert_eq!(bond.slashed_total, 300);
    assert_eq!(bond.good_streak, 0);
    assert_eq!(ctx.token.balance(&ctx.treasury), 300);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn slash_cannot_exceed_bond() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &200);
    ctx.client.slash(&ctx.admin, &eng, &201, &None);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn withdraw_after_slash_requires_recovery_streak() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    for _ in 0..(RECOVERY_STREAK - 1) {
        ctx.client.record_performance(&ctx.admin, &eng, &true);
    }
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
fn withdraw_after_recovery_streak_succeeds() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    for _ in 0..RECOVERY_STREAK {
        ctx.client.record_performance(&ctx.admin, &eng, &true);
    }

    ctx.client.withdraw_bond(&eng, &400);
    assert_eq!(ctx.client.get_bond(&eng).staked, 0);
    // 1000 minted - 500 posted + 400 withdrawn
    assert_eq!(ctx.token.balance(&eng), 900);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn dispute_blocks_withdrawal() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    assert!(!ctx.client.is_bonded(&eng));
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn cannot_open_two_disputes() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    open_test_dispute(&ctx, &eng);
}

#[test]
fn resolving_dispute_restores_bonded_status() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);
    assert!(ctx.client.is_bonded(&eng));
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn resolve_without_dispute_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn withdrawal_cannot_leave_dust_below_minimum() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &150);
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
fn full_withdrawal_is_allowed_even_below_minimum() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &150);
    ctx.client.withdraw_bond(&eng, &150);
    assert_eq!(ctx.client.get_bond(&eng).staked, 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_slash() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let intruder = Address::generate(&env);
    ctx.client.slash(&intruder, &eng, &100, &None);
}

#[test]
fn history_records_bond_and_performance_events() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    ctx.client.slash(&ctx.admin, &eng, &50, &None);

    let history = ctx.client.get_history(&eng);
    let kinds: [EventKind; 3] = [
        history.get(0).unwrap().kind,
        history.get(1).unwrap().kind,
        history.get(2).unwrap().kind,
    ];
    assert_eq!(
        kinds,
        [EventKind::Posted, EventKind::PoorJob, EventKind::Slashed]
    );
    assert_eq!(history.get(2).unwrap().amount, 50);
}

#[test]
fn upheld_dispute_records_outcome_and_links_slash() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);

    let id = open_test_dispute(&ctx, &eng);
    assert_eq!(id, 1);
    let open = ctx.client.get_dispute(&eng, &id);
    assert_eq!(open.outcome, DisputeOutcome::Pending);
    assert_eq!(open.slashed_total, 0);

    // Slashing is refused while the dispute is open, so resolve it before slashing.
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);
    ctx.client.slash(&ctx.admin, &eng, &120, &Some(id));
    ctx.client.slash(&ctx.admin, &eng, &30, &None);

    let resolved = ctx.client.get_dispute(&eng, &id);
    assert_eq!(resolved.outcome, DisputeOutcome::Upheld);
    // Only the slash linked to the dispute is counted against it.
    assert_eq!(resolved.slashed_total, 120);
    assert_eq!(ctx.client.get_bond(&eng).slashed_total, 150);
    assert!(!ctx.client.get_bond(&eng).dispute_open);
}

#[test]
fn dismissed_dispute_records_outcome_without_slash() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);

    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);

    let dispute = ctx.client.get_dispute(&eng, &id);
    assert_eq!(dispute.outcome, DisputeOutcome::Dismissed);
    assert_eq!(dispute.slashed_total, 0);
    assert_eq!(ctx.client.get_bond(&eng).slashed_total, 0);
    assert!(ctx.client.is_bonded(&eng));
}

#[test]
fn each_dispute_gets_its_own_identifier_and_slash_link() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);

    let first = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);
    let second = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);
    assert_eq!((first, second), (1, 2));

    ctx.client.slash(&ctx.admin, &eng, &50, &Some(second));
    assert_eq!(ctx.client.get_dispute(&eng, &first).slashed_total, 0);
    assert_eq!(ctx.client.get_dispute(&eng, &second).slashed_total, 50);
    assert_eq!(
        ctx.client.get_dispute(&eng, &first).outcome,
        DisputeOutcome::Dismissed
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn slash_linked_to_unknown_dispute_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.slash(&ctx.admin, &eng, &10, &Some(1));
}

#[test]
fn history_truncation_is_counted_and_keeps_newest_entries() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    // Posted is entry 0; each post_bond adds one entry, so this overflows MAX_HISTORY.
    let extra = 5u32;
    ctx.client.post_bond(&eng, &1);
    for _ in 0..(MAX_HISTORY + extra - 1) {
        ctx.client.record_performance(&ctx.admin, &eng, &true);
    }
    ctx.client.record_performance(&ctx.admin, &eng, &false);

    let history = ctx.client.get_history(&eng);
    assert_eq!(history.len(), MAX_HISTORY);
    assert_eq!(ctx.client.get_history_dropped(&eng), extra + 1);
    // The oldest surviving entry is the one that was (extra + 1) positions from the start.
    assert_eq!(
        history.get(MAX_HISTORY - 1).unwrap().kind,
        EventKind::PoorJob
    );
    assert_eq!(history.get(0).unwrap().kind, EventKind::GoodJob);
}

#[test]
fn history_below_limit_drops_nothing() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &true);
    assert_eq!(ctx.client.get_history(&eng).len(), 2);
    assert_eq!(ctx.client.get_history_dropped(&eng), 0);
}

/// Small deterministic xorshift generator. Each run is reproducible from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const ENGINEERS: usize = 3;
const ENGINEER_FUNDS: i128 = 10_000;

/// Property: for every engineer, deposits equal staked + slashed + withdrawn, and the
/// contract, treasury and engineer balances together conserve the minted supply.
/// Random sequences of stake, withdraw, slash, performance and dispute calls are run
/// under several seeds, and the invariants are checked after every step.
#[test]
fn accounting_invariants_hold_under_random_operation_sequences() {
    for seed in 1..=6u64 {
        run_random_sequence(seed, 200);
    }
}

fn run_random_sequence(seed: u64, steps: u32) {
    let env = Env::default();
    let ctx = setup(&env, 50);
    let engineers: [Address; ENGINEERS] =
        core::array::from_fn(|_| funded_engineer(&ctx, ENGINEER_FUNDS));
    let minted = ENGINEER_FUNDS * ENGINEERS as i128;
    let mut deposited = [0i128; ENGINEERS];
    let mut withdrawn = [0i128; ENGINEERS];
    let mut rng = Rng(seed);

    for step in 0..steps {
        let i = rng.below(ENGINEERS as u64) as usize;
        let eng = &engineers[i];
        match rng.below(6) {
            0 => {
                let amount = 1 + rng.below(300) as i128;
                if ctx.client.try_post_bond(eng, &amount).is_ok() {
                    deposited[i] += amount;
                }
            }
            1 => {
                let amount = 1 + rng.below(300) as i128;
                if ctx.client.try_withdraw_bond(eng, &amount).is_ok() {
                    withdrawn[i] += amount;
                }
            }
            2 => {
                let amount = 1 + rng.below(200) as i128;
                let _ = ctx.client.try_slash(&ctx.admin, eng, &amount, &None);
            }
            3 => {
                let good = rng.below(2) == 0;
                let _ = ctx.client.try_record_performance(&ctx.admin, eng, &good);
            }
            4 => {
                let _ = ctx.client.try_open_dispute(
                    &ctx.admin,
                    eng,
                    &String::from_str(&env, "random"),
                    &BytesN::from_array(&env, &[1u8; 32]),
                    &TEST_CLAIM,
                );
            }
            _ => {
                let outcome = if rng.below(2) == 0 {
                    DisputeOutcome::Upheld
                } else {
                    DisputeOutcome::Dismissed
                };
                let _ = ctx.client.try_resolve_dispute(&ctx.admin, eng, &outcome);
            }
        }
        assert_accounting(&ctx, &engineers, &deposited, &withdrawn, minted, seed, step);
    }
}

fn assert_accounting(
    ctx: &Ctx,
    engineers: &[Address; ENGINEERS],
    deposited: &[i128; ENGINEERS],
    withdrawn: &[i128; ENGINEERS],
    minted: i128,
    seed: u64,
    step: u32,
) {
    let mut total_staked = 0i128;
    let mut total_slashed = 0i128;
    let mut total_held_by_engineers = 0i128;

    for i in 0..ENGINEERS {
        let bond = ctx.client.get_bond(&engineers[i]);
        assert!(
            bond.staked >= 0,
            "negative stake (seed {seed}, step {step})"
        );
        assert!(
            bond.slashed_total >= 0,
            "negative slash total (seed {seed}, step {step})"
        );
        assert_eq!(
            deposited[i],
            bond.staked + bond.slashed_total + withdrawn[i],
            "per-engineer accounting (seed {seed}, step {step})"
        );
        total_staked += bond.staked;
        total_slashed += bond.slashed_total;
        total_held_by_engineers += ctx.token.balance(&engineers[i]);
    }

    assert_eq!(
        ctx.token.balance(&ctx.contract_id),
        total_staked,
        "contract holds exactly the total stake (seed {seed}, step {step})"
    );
    assert_eq!(
        ctx.token.balance(&ctx.treasury),
        total_slashed,
        "treasury holds exactly the total slashed (seed {seed}, step {step})"
    );
    assert_eq!(
        total_held_by_engineers + total_staked + total_slashed,
        minted,
        "supply is conserved (seed {seed}, step {step})"
    );
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn slash_is_blocked_while_dispute_is_open() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
}

#[test]
fn slash_succeeds_after_dispute_is_resolved() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    assert_eq!(ctx.client.get_bond(&eng).staked, 400);
    assert_eq!(ctx.token.balance(&ctx.treasury), 100);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn withdrawal_blocked_just_before_dispute_deadline() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    open_test_dispute(&ctx, &eng);
    env.ledger().set_timestamp(1_000 + DISPUTE_TIMEOUT_SECS - 1);
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
fn withdrawal_allowed_after_dispute_deadline() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    open_test_dispute(&ctx, &eng);
    env.ledger().set_timestamp(1_000 + DISPUTE_TIMEOUT_SECS);

    ctx.client.withdraw_bond(&eng, &500);

    let bond = ctx.client.get_bond(&eng);
    assert_eq!(bond.staked, 0);
    assert!(!bond.dispute_open);
    assert_eq!(bond.dispute_opened_at, 0);
    assert_eq!(ctx.token.balance(&eng), 1_000);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn slashed_withdrawal_blocked_just_before_slash_exit_window() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    env.ledger().set_timestamp(1_000 + SLASH_EXIT_SECS - 1);
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
fn slashed_engineer_withdraws_without_streak_after_slash_exit_window() {
    // Admin never records good jobs (e.g. admin key lost). The time-based exit must still
    // return the remaining stake to the engineer.
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    env.ledger().set_timestamp(1_000 + SLASH_EXIT_SECS);

    ctx.client.withdraw_bond(&eng, &400);

    let bond = ctx.client.get_bond(&eng);
    assert_eq!(bond.staked, 0);
    assert_eq!(bond.good_streak, 0);
    assert_eq!(ctx.token.balance(&eng), 900);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn repeated_slash_restarts_slash_exit_window() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);
    env.ledger().set_timestamp(1_000 + SLASH_EXIT_SECS - 10);
    ctx.client.slash(&ctx.admin, &eng, &50, &None);
    // The first window has passed, but the second slash restarted it.
    env.ledger().set_timestamp(1_000 + SLASH_EXIT_SECS);
    ctx.client.withdraw_bond(&eng, &100);
}

#[test]
fn record_performance_rejects_engineer_without_bond() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = Address::generate(&env);
    assert!(ctx
        .client
        .try_record_performance(&ctx.admin, &eng, &true)
        .is_err());
    let exists = env.as_contract(&ctx.contract_id, || {
        env.storage()
            .persistent()
            .has(&crate::DataKey::Bond(eng.clone()))
    });
    assert!(!exists, "no bond record may be created");
}

#[test]
fn open_dispute_rejects_engineer_without_bond() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = Address::generate(&env);
    assert!(ctx
        .client
        .try_open_dispute(
            &ctx.admin,
            &eng,
            &test_reason(&env),
            &test_evidence(&env),
            &TEST_CLAIM
        )
        .is_err());
    let exists = env.as_contract(&ctx.contract_id, || {
        env.storage()
            .persistent()
            .has(&crate::DataKey::Bond(eng.clone()))
    });
    assert!(!exists, "no bond record may be created");
}

#[test]
fn open_dispute_stores_reason_evidence_and_actor() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let reason = String::from_str(&env, "delivered wrong artifact");
    let evidence = BytesN::from_array(&env, &[9u8; 32]);
    let id = ctx
        .client
        .open_dispute(&ctx.admin, &eng, &reason, &evidence, &TEST_CLAIM);

    let record = ctx.client.get_dispute(&eng, &id);
    assert_eq!(record.opened_by, ctx.admin);
    assert_eq!(record.reason, reason);
    assert_eq!(record.evidence_hash, evidence);
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn get_dispute_unknown_id_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.get_dispute(&eng, &1);
}

#[test]
fn dispute_record_survives_resolution() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let reason = String::from_str(&env, "audit trail");
    let evidence = BytesN::from_array(&env, &[3u8; 32]);
    let id = ctx
        .client
        .open_dispute(&ctx.admin, &eng, &reason, &evidence, &TEST_CLAIM);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);

    let record = ctx.client.get_dispute(&eng, &id);
    assert_eq!(record.outcome, DisputeOutcome::Upheld);
    assert_eq!(record.reason, reason);
    assert_eq!(record.evidence_hash, evidence);
}

#[test]
#[should_panic(expected = "Error(Contract, #13)")]
fn open_dispute_rejects_empty_reason() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.open_dispute(
        &ctx.admin,
        &eng,
        &String::from_str(&env, ""),
        &test_evidence(&env),
        &TEST_CLAIM,
    );
}

#[test]
fn open_dispute_accepts_reason_at_max_length() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let reason = String::from_str(&env, &"r".repeat(MAX_REASON_LEN as usize));
    let id = ctx
        .client
        .open_dispute(&ctx.admin, &eng, &reason, &test_evidence(&env), &TEST_CLAIM);

    assert_eq!(ctx.client.get_dispute(&eng, &id).reason, reason);
}

#[test]
#[should_panic(expected = "Error(Contract, #14)")]
fn open_dispute_rejects_reason_over_max_length() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.open_dispute(
        &ctx.admin,
        &eng,
        &String::from_str(&env, &"r".repeat(MAX_REASON_LEN as usize + 1)),
        &test_evidence(&env),
        &TEST_CLAIM,
    );
}

/// Contract error code for [`crate::ContractError::Paused`].
fn paused_error() -> Error {
    Error::from_contract_error(17)
}

#[test]
fn pause_is_admin_only() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    assert!(!ctx.client.is_paused());
    ctx.client.pause(&ctx.admin);
    assert!(ctx.client.is_paused());
    ctx.client.unpause(&ctx.admin);
    assert!(!ctx.client.is_paused());
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_pause() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let stranger = Address::generate(&env);
    ctx.client.pause(&stranger);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_unpause() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    ctx.client.pause(&ctx.admin);
    let stranger = Address::generate(&env);
    ctx.client.unpause(&stranger);
}

#[test]
fn every_state_changing_call_is_blocked_while_paused() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 10_000);
    // Put the engineer in a state where every mutating call would otherwise be valid:
    // a bond, a poor job, a slash (so a withdrawal would need recovery), and no dispute.
    ctx.client.post_bond(&eng, &1_000);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    ctx.client.slash(&ctx.admin, &eng, &100, &None);

    ctx.client.pause(&ctx.admin);

    let reason = test_reason(&env);
    let evidence = test_evidence(&env);
    assert_eq!(
        ctx.client.try_post_bond(&eng, &100).unwrap_err(),
        Ok(paused_error())
    );
    assert_eq!(
        ctx.client
            .try_record_performance(&ctx.admin, &eng, &true)
            .unwrap_err(),
        Ok(paused_error())
    );
    assert_eq!(
        ctx.client
            .try_open_dispute(&ctx.admin, &eng, &reason, &evidence, &TEST_CLAIM)
            .unwrap_err(),
        Ok(paused_error())
    );
    assert_eq!(
        ctx.client
            .try_slash(&ctx.admin, &eng, &10, &None)
            .unwrap_err(),
        Ok(paused_error())
    );
    assert_eq!(
        ctx.client.try_withdraw_bond(&eng, &10).unwrap_err(),
        Ok(paused_error())
    );
    assert_eq!(
        ctx.client
            .try_resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed)
            .unwrap_err(),
        Ok(paused_error())
    );

    // Nothing changed while paused.
    assert_eq!(ctx.client.get_bond(&eng).staked, 900);
    assert_eq!(ctx.client.get_history(&eng).len(), 3);

    // Read-only calls keep working.
    assert!(ctx.client.is_paused());
    assert_eq!(ctx.client.get_bond(&eng).slashed_total, 100);
}

#[test]
fn unpause_restores_state_changing_calls() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.pause(&ctx.admin);
    assert!(ctx.client.try_post_bond(&eng, &100).is_err());

    ctx.client.unpause(&ctx.admin);
    ctx.client.post_bond(&eng, &100);
    assert_eq!(ctx.client.get_bond(&eng).staked, 100);
}

/// Fills an engineer's history to [`MAX_HISTORY`] entries and beyond, then returns the engineer.
fn engineer_with_full_history(ctx: &Ctx) -> Address {
    let eng = funded_engineer(ctx, 1_000);
    ctx.client.post_bond(&eng, &1);
    for _ in 0..(MAX_HISTORY + 9) {
        ctx.client.record_performance(&ctx.admin, &eng, &true);
    }
    eng
}

#[test]
fn history_page_matches_full_history_at_max_length() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = engineer_with_full_history(&ctx);

    let full = ctx.client.get_history(&eng);
    assert_eq!(full.len(), MAX_HISTORY);
    assert_eq!(ctx.client.get_history_page(&eng, &0, &MAX_HISTORY), full);
}

#[test]
fn history_page_walks_the_whole_max_length_history() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = engineer_with_full_history(&ctx);
    let full = ctx.client.get_history(&eng);

    let page_size = 7;
    let mut collected = soroban_sdk::Vec::new(&env);
    let mut offset = 0;
    loop {
        let page = ctx.client.get_history_page(&eng, &offset, &page_size);
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= page_size);
        for event in page.iter() {
            collected.push_back(event);
        }
        offset += page.len();
    }
    assert_eq!(collected, full);
}

#[test]
fn history_page_last_page_is_partial() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = engineer_with_full_history(&ctx);
    let full = ctx.client.get_history(&eng);

    let tail = ctx.client.get_history_page(&eng, &(MAX_HISTORY - 3), &10);
    assert_eq!(tail.len(), 3);
    assert_eq!(tail.get(0).unwrap(), full.get(MAX_HISTORY - 3).unwrap());
    assert_eq!(tail.get(2).unwrap(), full.get(MAX_HISTORY - 1).unwrap());
}

#[test]
fn history_page_limit_is_capped_at_max_history() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = engineer_with_full_history(&ctx);

    let page = ctx.client.get_history_page(&eng, &0, &u32::MAX);
    assert_eq!(page.len(), MAX_HISTORY);
}

#[test]
fn history_page_out_of_range_or_zero_limit_is_empty() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = engineer_with_full_history(&ctx);

    assert!(ctx
        .client
        .get_history_page(&eng, &MAX_HISTORY, &10)
        .is_empty());
    assert!(ctx
        .client
        .get_history_page(&eng, &u32::MAX, &u32::MAX)
        .is_empty());
    assert!(ctx.client.get_history_page(&eng, &0, &0).is_empty());
}

#[test]
fn history_page_for_unknown_engineer_is_empty() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let stranger = Address::generate(&env);
    assert!(ctx.client.get_history_page(&stranger, &0, &10).is_empty());
}

#[test]
fn every_history_entry_carries_the_schema_version() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    let dispute_id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);
    ctx.client.slash(&ctx.admin, &eng, &10, &Some(dispute_id));

    let history = ctx.client.get_history(&eng);
    assert_eq!(history.len(), 5);
    for event in history.iter() {
        assert_eq!(event.schema_version, HISTORY_SCHEMA_VERSION);
    }
    assert_eq!(HISTORY_SCHEMA_VERSION, 1);
}

/// Contract error value for a given [`crate::ContractError`] code.
fn contract_error(code: u32) -> Error {
    Error::from_contract_error(code)
}

#[test]
fn engineer_can_contest_a_poor_job() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);

    // History: Posted at 0, PoorJob at 1.
    let id =
        ctx.client
            .open_performance_dispute(&eng, &1, &test_reason(&env), &test_evidence(&env));
    assert_eq!(id, 1);

    let dispute = ctx.client.get_dispute(&eng, &id);
    assert_eq!(dispute.opened_by, eng);
    assert_eq!(dispute.outcome, DisputeOutcome::Pending);
    assert_eq!(dispute.reason, test_reason(&env));
    let contested = dispute.contested_entry.get(0).unwrap();
    assert_eq!(contested.kind, EventKind::PoorJob);
    assert_eq!(contested, ctx.client.get_history(&eng).get(1).unwrap());

    let bond = ctx.client.get_bond(&eng);
    assert!(bond.dispute_open);
    assert_eq!(bond.dispute_count, 1);
    assert!(!ctx.client.is_bonded(&eng));
}

#[test]
fn admin_dispute_has_no_contested_entry() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    let id = open_test_dispute(&ctx, &eng);
    assert!(ctx.client.get_dispute(&eng, &id).contested_entry.is_empty());
}

#[test]
fn engineer_dispute_blocks_withdrawal_until_admin_resolves_it() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    ctx.client
        .open_performance_dispute(&eng, &1, &test_reason(&env), &test_evidence(&env));

    assert_eq!(
        ctx.client.try_withdraw_bond(&eng, &10).unwrap_err(),
        Ok(contract_error(7))
    );

    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);
    let dispute = ctx.client.get_dispute(&eng, &1);
    assert_eq!(dispute.outcome, DisputeOutcome::Upheld);
    assert!(!ctx.client.get_bond(&eng).dispute_open);
    ctx.client.withdraw_bond(&eng, &10);
    assert_eq!(ctx.token.balance(&eng), 910);
}

#[test]
fn performance_dispute_rejects_entry_that_is_not_a_poor_job() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &true);

    // Index 0 is Posted and index 1 is GoodJob.
    for index in [0u32, 1] {
        assert_eq!(
            ctx.client
                .try_open_performance_dispute(
                    &eng,
                    &index,
                    &test_reason(&env),
                    &test_evidence(&env)
                )
                .unwrap_err(),
            Ok(contract_error(19))
        );
    }
    assert!(!ctx.client.get_bond(&eng).dispute_open);
}

#[test]
fn performance_dispute_rejects_index_past_end_of_history() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);

    assert_eq!(
        ctx.client
            .try_open_performance_dispute(&eng, &2, &test_reason(&env), &test_evidence(&env))
            .unwrap_err(),
        Ok(contract_error(18))
    );
}

#[test]
fn performance_dispute_rejects_engineer_without_bond() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let stranger = Address::generate(&env);
    assert_eq!(
        ctx.client
            .try_open_performance_dispute(&stranger, &0, &test_reason(&env), &test_evidence(&env))
            .unwrap_err(),
        Ok(contract_error(18))
    );
}

#[test]
fn performance_dispute_rejects_empty_and_long_reasons() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);

    assert_eq!(
        ctx.client
            .try_open_performance_dispute(
                &eng,
                &1,
                &String::from_str(&env, ""),
                &test_evidence(&env)
            )
            .unwrap_err(),
        Ok(contract_error(13))
    );
    let long = String::from_bytes(&env, &[b'x'; (MAX_REASON_LEN + 1) as usize]);
    assert_eq!(
        ctx.client
            .try_open_performance_dispute(&eng, &1, &long, &test_evidence(&env))
            .unwrap_err(),
        Ok(contract_error(14))
    );
}

#[test]
fn performance_dispute_is_blocked_while_another_dispute_is_open() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    open_test_dispute(&ctx, &eng);

    assert_eq!(
        ctx.client
            .try_open_performance_dispute(&eng, &1, &test_reason(&env), &test_evidence(&env))
            .unwrap_err(),
        Ok(contract_error(9))
    );
}

#[test]
fn performance_dispute_is_blocked_while_paused() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    ctx.client.pause(&ctx.admin);

    assert_eq!(
        ctx.client
            .try_open_performance_dispute(&eng, &1, &test_reason(&env), &test_evidence(&env))
            .unwrap_err(),
        Ok(paused_error())
    );
}

#[test]
fn contested_entry_survives_history_truncation() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &100);
    ctx.client.record_performance(&ctx.admin, &eng, &false);
    let id =
        ctx.client
            .open_performance_dispute(&eng, &1, &test_reason(&env), &test_evidence(&env));
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);

    // Push the poor job out of the capped history.
    for _ in 0..MAX_HISTORY {
        ctx.client.record_performance(&ctx.admin, &eng, &true);
    }
    assert!(ctx
        .client
        .get_history(&eng)
        .iter()
        .all(|e| e.kind != EventKind::PoorJob));

    let dispute = ctx.client.get_dispute(&eng, &id);
    assert_eq!(
        dispute.contested_entry.get(0).unwrap().kind,
        EventKind::PoorJob
    );
}

#[test]
fn timed_out_dispute_records_timed_out_outcome() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    let id = open_test_dispute(&ctx, &eng);
    env.ledger().set_timestamp(1_000 + DISPUTE_TIMEOUT_SECS);

    ctx.client.withdraw_bond(&eng, &100);

    let record = ctx.client.get_dispute(&eng, &id);
    assert_eq!(record.outcome, DisputeOutcome::TimedOut);
    assert_eq!(record.reason, test_reason(&env));
    assert_eq!(record.evidence_hash, test_evidence(&env));
}

#[test]
fn timeout_is_logged_as_its_own_event_not_dispute_resolved() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    open_test_dispute(&ctx, &eng);
    env.ledger().set_timestamp(1_000 + DISPUTE_TIMEOUT_SECS);

    ctx.client.withdraw_bond(&eng, &100);

    let history = ctx.client.get_history(&eng);
    let mut timed_out = 0;
    let mut resolved = 0;
    for event in history.iter() {
        match event.kind {
            EventKind::DisputeTimedOut => timed_out += 1,
            EventKind::DisputeResolved => resolved += 1,
            _ => {}
        }
    }
    assert_eq!(timed_out, 1);
    assert_eq!(resolved, 0);
}

#[test]
fn admin_resolution_still_records_resolved_not_timed_out() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    env.ledger().set_timestamp(1_000);
    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Dismissed);

    assert_eq!(
        ctx.client.get_dispute(&eng, &id).outcome,
        DisputeOutcome::Dismissed
    );
    let history = ctx.client.get_history(&eng);
    assert!(history.iter().all(|e| e.kind != EventKind::DisputeTimedOut));
}

#[test]
#[should_panic(expected = "Error(Contract, #15)")]
fn resolve_dispute_rejects_timed_out_outcome() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::TimedOut);
}

#[test]
#[should_panic(expected = "Error(Contract, #15)")]
fn resolve_dispute_rejects_pending_outcome() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Pending);
}

#[test]
fn open_dispute_stores_claimed_amount() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let id = open_test_dispute(&ctx, &eng);
    assert_eq!(ctx.client.get_dispute(&eng, &id).claimed, TEST_CLAIM);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn open_dispute_rejects_non_positive_claim() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.open_dispute(
        &ctx.admin,
        &eng,
        &test_reason(&env),
        &test_evidence(&env),
        &0,
    );
}

#[test]
fn linked_slashes_may_sum_exactly_to_claim() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);

    ctx.client.slash(&ctx.admin, &eng, &120, &Some(id));
    ctx.client.slash(&ctx.admin, &eng, &80, &Some(id));

    assert_eq!(ctx.client.get_dispute(&eng, &id).slashed_total, TEST_CLAIM);
    assert_eq!(ctx.client.get_bond(&eng).staked, 300);
}

#[test]
#[should_panic(expected = "Error(Contract, #16)")]
fn slash_linked_past_claim_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);

    ctx.client.slash(&ctx.admin, &eng, &120, &Some(id));
    // 120 + 81 exceeds the 200 claimed.
    ctx.client.slash(&ctx.admin, &eng, &81, &Some(id));
}

#[test]
#[should_panic(expected = "Error(Contract, #16)")]
fn single_slash_larger_than_claim_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);

    // Even though the bond holds 500, one dispute cannot claim more than it was opened for.
    ctx.client.slash(&ctx.admin, &eng, &201, &Some(id));
}

#[test]
fn unlinked_slash_is_not_limited_by_any_claim() {
    let env = Env::default();
    let ctx = setup(&env, 0);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    let id = open_test_dispute(&ctx, &eng);
    ctx.client
        .resolve_dispute(&ctx.admin, &eng, &DisputeOutcome::Upheld);

    ctx.client.slash(&ctx.admin, &eng, &200, &Some(id));
    // Slashes without a dispute link are not part of any claim.
    ctx.client.slash(&ctx.admin, &eng, &250, &None);
    assert_eq!(ctx.client.get_bond(&eng).slashed_total, 450);
    assert_eq!(ctx.client.get_dispute(&eng, &id).slashed_total, 200);
}

#[test]
fn partial_withdrawal_allowed_after_minimum_is_raised_for_existing_bond() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);

    ctx.client.set_min_bond(&ctx.admin, &400);

    // Opened under a minimum of 100, so the floor stays at 100 after the raise.
    assert_eq!(ctx.client.bond_floor(&eng), 100);
    ctx.client.withdraw_bond(&eng, &100);
    let bond = ctx.client.get_bond(&eng);
    assert_eq!(bond.staked, 400);
    assert_eq!(ctx.token.balance(&eng), 600);
    assert!(ctx.client.is_bonded(&eng));
}

#[test]
fn existing_bond_still_cannot_leave_dust_below_its_own_floor() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.set_min_bond(&ctx.admin, &400);

    // Remaining 50 is below the original floor of 100, so this is rejected.
    assert!(ctx.client.try_withdraw_bond(&eng, &450).is_err());
    // Withdrawing everything is still allowed.
    ctx.client.withdraw_bond(&eng, &500);
    assert_eq!(ctx.client.get_bond(&eng).staked, 0);
}

#[test]
fn bond_opened_after_raise_uses_new_minimum() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    ctx.client.set_min_bond(&ctx.admin, &400);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);

    assert_eq!(ctx.client.bond_floor(&eng), 400);
    // Remaining 300 is below the new minimum of 400.
    assert!(ctx.client.try_withdraw_bond(&eng, &200).is_err());
    ctx.client.withdraw_bond(&eng, &100);
    assert_eq!(ctx.client.get_bond(&eng).staked, 400);
}

#[test]
fn reopening_a_fully_withdrawn_bond_adopts_current_minimum() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &500);
    ctx.client.withdraw_bond(&eng, &500);
    ctx.client.set_min_bond(&ctx.admin, &400);

    ctx.client.post_bond(&eng, &500);
    assert_eq!(ctx.client.bond_floor(&eng), 400);
}

#[test]
fn top_up_keeps_original_floor() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let eng = funded_engineer(&ctx, 1_000);
    ctx.client.post_bond(&eng, &150);
    ctx.client.set_min_bond(&ctx.admin, &400);

    ctx.client.post_bond(&eng, &100);
    assert_eq!(ctx.client.bond_floor(&eng), 100);
    ctx.client.withdraw_bond(&eng, &150);
    assert_eq!(ctx.client.get_bond(&eng).staked, 100);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_set_min_bond() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    let outsider = Address::generate(&env);
    ctx.client.set_min_bond(&outsider, &400);
}

#[test]
#[should_panic(expected = "Error(Contract, #4)")]
fn set_min_bond_rejects_negative_minimum() {
    let env = Env::default();
    let ctx = setup(&env, 100);
    ctx.client.set_min_bond(&ctx.admin, &-1);
}
