use super::*;
use soroban_sdk::{
    symbol_short, testutils::Address as _, testutils::Events as _, testutils::Ledger, token,
    Address, Env, IntoVal, String, Symbol, TryFromVal,
};

const T0: u64 = 10_000;
const PERIOD: u64 = 1_000;
/// Treasury tokens minted to the admin in `setup`.
const ADMIN_FUNDS: i128 = 1_000_000;
const EXECUTION_WINDOW: u64 = 1_000;

fn config() -> GovernanceConfig {
    GovernanceConfig {
        voting_period_secs: PERIOD,
        quorum_bps: 2_000,
        approval_threshold_bps: 5_000,
        min_proposal_shares: 10,
        execution_delay_secs: 0,
        execution_window_secs: EXECUTION_WINDOW,
    }
}

struct Ctx<'a> {
    env: &'a Env,
    client: GovernanceClient<'a>,
    admin: Address,
    /// Treasury token; the admin holds `ADMIN_FUNDS` of it.
    token: Address,
}

fn setup(env: &Env) -> Ctx<'_> {
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = T0);
    let admin = Address::generate(env);
    let token = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    token::StellarAssetClient::new(env, &token).mint(&admin, &ADMIN_FUNDS);
    let id = env.register(Governance, ());
    let client = GovernanceClient::new(env, &id);
    client.initialize(&admin, &config());
    client.set_token(&admin, &token);
    Ctx {
        env,
        client,
        admin,
        token,
    }
}

fn token_balance(ctx: &Ctx, who: &Address) -> i128 {
    token::Client::new(ctx.env, &ctx.token).balance(who)
}

/// Mints shares to a fresh holder in its own ledger. The ledger then advances, so
/// the holder can propose from a later ledger than the one it was funded in.
fn holder(ctx: &Ctx, shares: u64) -> Address {
    let addr = Address::generate(ctx.env);
    ctx.client.mint_shares(&ctx.admin, &addr, &shares);
    next_ledger(ctx.env);
    addr
}

/// Mints shares to a fresh holder while respecting the per-epoch mint cap: each
/// chunk is at most the 1,000-share floor, and the epoch advances after every mint.
fn mint_paced(ctx: &Ctx, shares: u64) -> Address {
    let addr = Address::generate(ctx.env);
    let mut left = shares;
    while left > 0 {
        let chunk = left.min(1_000);
        ctx.client.mint_shares(&ctx.admin, &addr, &chunk);
        left -= chunk;
        ctx.env
            .ledger()
            .with_mut(|li| li.timestamp += MINT_EPOCH_SECS);
    }
    next_ledger(ctx.env);
    addr
}

fn next_ledger(env: &Env) {
    env.ledger()
        .with_mut(|li| li.sequence_number += 1);
}

fn contract_err(code: ContractError) -> soroban_sdk::Error {
    soroban_sdk::Error::from_contract_error(code as u32)
}

fn param_kind(value: u64) -> ProposalKind {
    ProposalKind::Parameter(symbol_short!("FEE_BPS"), value)
}

fn title(env: &Env) -> String {
    String::from_str(env, "Adjust fee")
}

fn at(env: &Env, ts: u64) {
    env.ledger().with_mut(|li| li.timestamp = ts);
}

#[test]
fn mint_and_transfer_shares() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let b = Address::generate(&env);
    assert_eq!(ctx.client.get_total_shares(), 100);

    ctx.client.transfer_shares(&a, &b, &40);
    assert_eq!(ctx.client.get_shares(&a), 60);
    assert_eq!(ctx.client.get_shares(&b), 40);
    assert_eq!(
        ctx.client.try_transfer_shares(&b, &a, &41),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
}

#[test]
fn non_admin_cannot_mint_or_fund() {
    let env = Env::default();
    let ctx = setup(&env);
    let other = Address::generate(&env);
    let who = Address::generate(&env);
    assert_eq!(
        ctx.client.try_mint_shares(&other, &who, &5),
        Err(Ok(contract_err(ContractError::UnauthorizedAdmin)))
    );
    assert_eq!(
        ctx.client.try_fund_treasury(&other, &5),
        Err(Ok(contract_err(ContractError::UnauthorizedAdmin)))
    );
}

#[test]
fn transfer_emits_from_to_amount_event() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let b = Address::generate(&env);

    ctx.client.transfer_shares(&a, &b, &40);

    let events = env.events().all();
    let (_contract, topics, data) = events.last().unwrap();
    assert_eq!(
        topics,
        soroban_sdk::Vec::from_array(&env, [TRANSFER_TOPIC.into_val(&env)])
    );
    let payload: (Address, Address, u64) = data.into_val(&env);
    assert_eq!(payload, (a, b, 40u64));
}

#[test]
fn mint_is_capped_per_epoch_and_resets_next_epoch() {
    let env = Env::default();
    let ctx = setup(&env);
    // The first mint of an empty registry gets the floor allowance.
    let a = Address::generate(&env);
    ctx.client.mint_shares(&ctx.admin, &a, &MINT_EPOCH_MIN_CAP);
    assert_eq!(
        ctx.client.try_mint_shares(&ctx.admin, &a, &1),
        Err(Ok(contract_err(ContractError::MintCapExceeded)))
    );
    assert_eq!(ctx.client.get_total_shares(), MINT_EPOCH_MIN_CAP);

    // A new epoch starts a fresh allowance, sized from the supply at its start.
    at(&env, T0 + MINT_EPOCH_SECS);
    let expected_cap = mint_cap_for_supply(MINT_EPOCH_MIN_CAP);
    ctx.client.mint_shares(&ctx.admin, &a, &expected_cap);
    assert_eq!(
        ctx.client.try_mint_shares(&ctx.admin, &a, &1),
        Err(Ok(contract_err(ContractError::MintCapExceeded)))
    );
}

#[test]
fn mint_cap_is_bps_of_supply_above_the_floor() {
    // Below the point where 10% of supply exceeds the floor, the floor applies.
    assert_eq!(mint_cap_for_supply(0), MINT_EPOCH_MIN_CAP);
    assert_eq!(mint_cap_for_supply(10_000), MINT_EPOCH_MIN_CAP);
    // Above it, the cap is `MINT_EPOCH_CAP_BPS` of the supply.
    assert_eq!(mint_cap_for_supply(100_000), 10_000);
    assert_eq!(mint_cap_for_supply(u64::MAX), u64::MAX / 10);
}

#[test]
fn mint_event_carries_the_new_total() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);

    let events = env.events().all();
    let (_contract, topics, data) = events.last().unwrap();
    assert_eq!(
        topics,
        soroban_sdk::Vec::from_array(&env, [MINT_TOPIC.into_val(&env), a.clone().into_val(&env)])
    );
    let payload: (Address, u64, u64) = data.into_val(&env);
    assert_eq!(payload, (ctx.admin.clone(), 100u64, 100u64));
}

#[test]
fn fund_treasury_emits_funder_and_amount_event() {
    let env = Env::default();
    let ctx = setup(&env);

    ctx.client.fund_treasury(&ctx.admin, &500);

    let events = env.events().all();
    let (_contract, topics, data) = events.last().unwrap();
    assert_eq!(
        topics,
        soroban_sdk::Vec::from_array(&env, [FUND_TOPIC.into_val(&env)])
    );
    let payload: (Address, u64) = data.into_val(&env);
    assert_eq!(payload, (ctx.admin.clone(), 500u64));
}

#[test]
fn active_proposals_per_address_are_capped() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = holder(&ctx, 50);
    let other = holder(&ctx, 50);

    let mut ids = Vec::new(&env);
    for _ in 0..MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
        ids.push_back(
            ctx.client
                .create_proposal(&proposer, &title(&env), &param_kind(1)),
        );
    }
    assert_eq!(
        ctx.client
            .try_create_proposal(&proposer, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::ProposalLimitReached)))
    );
    // The cap is per address: another holder is unaffected.
    ctx.client
        .create_proposal(&other, &title(&env), &param_kind(1));

    // While voting is still open, the cap holds. Finalizing one of the
    // proposer's proposals after its period ends frees a slot.
    at(&env, T0 + PERIOD - 1);
    assert_eq!(
        ctx.client
            .try_create_proposal(&proposer, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::ProposalLimitReached)))
    );
    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&ids.get(0).unwrap());
    ctx.client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    // The create above also finalized the other ended proposals, so the cap is
    // again available for a full set of new proposals.
    for _ in 1..MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
        ctx.client
            .create_proposal(&proposer, &title(&env), &param_kind(1));
    }
    assert_eq!(
        ctx.client
            .try_create_proposal(&proposer, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::ProposalLimitReached)))
    );
}

#[test]
fn ended_proposals_are_finalized_by_the_proposers_next_create() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = holder(&ctx, 50);

    let mut ids = Vec::new(&env);
    for _ in 0..MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
        ids.push_back(
            ctx.client
                .create_proposal(&proposer, &title(&env), &param_kind(1)),
        );
    }
    // Every proposal has ended, and none has been finalized by anyone.
    at(&env, T0 + PERIOD);
    for id in ids.iter() {
        assert_eq!(ctx.client.get_proposal(&id).status, ProposalStatus::Active);
    }

    // The next create finalizes all of them and is not blocked by the cap.
    let fresh = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    for id in ids.iter() {
        let finalized = ctx.client.get_proposal(&id);
        assert_eq!(finalized.status, ProposalStatus::NoQuorum);
        assert_eq!(finalized.finalized_at, T0 + PERIOD);
    }
    assert_eq!(ctx.client.get_proposal(&fresh).status, ProposalStatus::Active);

    // Only the new proposal occupies a slot, so the proposer can fill the cap again.
    for _ in 1..MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
        ctx.client
            .create_proposal(&proposer, &title(&env), &param_kind(1));
    }
    assert_eq!(
        ctx.client
            .try_create_proposal(&proposer, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::ProposalLimitReached)))
    );
}

#[test]
fn finalizing_a_proposal_twice_does_not_double_count_slots() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = holder(&ctx, 50);
    let first = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    let second = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));

    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&first);
    assert_eq!(
        ctx.client.try_finalize_proposal(&first),
        Err(Ok(contract_err(ContractError::AlreadyFinalized)))
    );
    // Only `second` is still open. The next create finalizes it, so the full cap
    // of five is available again.
    for _ in 0..MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
        ctx.client
            .create_proposal(&proposer, &title(&env), &param_kind(1));
    }
    assert_eq!(
        ctx.client
            .try_create_proposal(&proposer, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::ProposalLimitReached)))
    );
    assert_eq!(ctx.client.get_proposal(&second).status, ProposalStatus::NoQuorum);
}

#[test]
fn invalid_config_is_rejected() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id);
    let mut bad = config();
    bad.quorum_bps = 10_001;
    assert_eq!(
        client.try_initialize(&admin, &bad),
        Err(Ok(contract_err(ContractError::InvalidConfig)))
    );
}

#[test]
fn shares_borrowed_within_one_ledger_do_not_qualify_a_proposer() {
    let env = Env::default();
    let ctx = setup(&env);
    let lender = holder(&ctx, 100);
    let borrower = Address::generate(&env);

    // Borrow the shares, propose, and return them, all in the same ledger.
    ctx.client.transfer_shares(&lender, &borrower, &100);
    assert_eq!(
        ctx.client
            .try_create_proposal(&borrower, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
    ctx.client.transfer_shares(&borrower, &lender, &100);
    assert_eq!(
        ctx.client
            .try_create_proposal(&borrower, &title(&env), &param_kind(1)),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
}

#[test]
fn shares_held_since_an_earlier_ledger_qualify_a_proposer() {
    let env = Env::default();
    let ctx = setup(&env);
    let lender = holder(&ctx, 100);
    let holder_b = Address::generate(&env);

    ctx.client.transfer_shares(&lender, &holder_b, &100);
    next_ledger(&env);
    ctx.client
        .create_proposal(&holder_b, &title(&env), &param_kind(1));
}

#[test]
fn proposer_needs_minimum_shares() {
    let env = Env::default();
    let ctx = setup(&env);
    let small = holder(&ctx, 9);
    assert_eq!(
        ctx.client
            .try_create_proposal(&small, &title(&env), &param_kind(25)),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
}

#[test]
fn invalid_proposals_are_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let p = holder(&ctx, 100);
    assert_eq!(
        ctx.client
            .try_create_proposal(&p, &String::from_str(&env, ""), &param_kind(1)),
        Err(Ok(contract_err(ContractError::InvalidProposal)))
    );
    let recipient = Address::generate(&env);
    assert_eq!(
        ctx.client
            .try_create_proposal(&p, &title(&env), &ProposalKind::Funding(recipient, 0)),
        Err(Ok(contract_err(ContractError::InvalidProposal)))
    );
}

#[test]
fn parameter_proposals_must_match_schema() {
    let env = Env::default();
    let ctx = setup(&env);
    let p = holder(&ctx, 100);

    // Unknown name is rejected at creation.
    assert_eq!(
        ctx.client.try_create_proposal(
            &p,
            &title(&env),
            &ProposalKind::Parameter(symbol_short!("NOPE"), 1),
        ),
        Err(Ok(contract_err(ContractError::UnknownParameter)))
    );
    // Values outside the FEE_BPS bounds (0..=1_000) are rejected at creation.
    assert_eq!(
        ctx.client
            .try_create_proposal(&p, &title(&env), &param_kind(1_001)),
        Err(Ok(contract_err(ContractError::ParameterOutOfRange)))
    );
    // Boundary values are accepted.
    ctx.client.create_proposal(&p, &title(&env), &param_kind(0));
    ctx.client
        .create_proposal(&p, &title(&env), &param_kind(1_000));
    assert_eq!(ctx.client.get_proposal_count(), 2);
}

#[test]
fn parameter_schema_bounds_are_looked_up_by_name() {
    let env = Env::default();
    assert_eq!(
        param_bounds(&env, &symbol_short!("FEE_BPS")),
        Some((0, 1_000))
    );
    assert_eq!(
        param_bounds(&env, &symbol_short!("HEARTBEAT")),
        Some((60, 86_400))
    );
    assert_eq!(param_bounds(&env, &symbol_short!("NOPE")), None);
}

#[test]
fn passing_parameter_proposal_is_executed() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 60);
    let b = holder(&ctx, 30);
    let _c = holder(&ctx, 10);

    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    ctx.client.vote(&a, &id, &true);
    ctx.client.vote(&b, &id, &false);

    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);
    ctx.client.execute_proposal(&id);

    assert_eq!(
        ctx.client.get_parameter(&symbol_short!("FEE_BPS")),
        Some(25)
    );
    let proposal = ctx.client.get_proposal(&id);
    assert_eq!(proposal.status, ProposalStatus::Executed);
    assert_eq!(proposal.executed_at, T0 + PERIOD);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::AlreadyExecuted)))
    );
}

#[test]
fn majority_against_rejects_and_blocks_execution() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 10);
    let b = holder(&ctx, 60);
    let _c = holder(&ctx, 30);

    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(99));
    ctx.client.vote(&a, &id, &true);
    ctx.client.vote(&b, &id, &false);

    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Rejected);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalNotPassed)))
    );
    assert_eq!(ctx.client.get_parameter(&symbol_short!("FEE_BPS")), None);
}

#[test]
fn turnout_below_quorum_fails_regardless_of_approval() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = holder(&ctx, 10);
    let _big = holder(&ctx, 90);
    // Only 10 of 100 shares vote (quorum is 20%).
    let id = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    ctx.client.vote(&proposer, &id, &true);

    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::NoQuorum);
}

#[test]
fn double_vote_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    ctx.client.vote(&a, &id, &true);
    assert_eq!(
        ctx.client.try_vote(&a, &id, &false),
        Err(Ok(contract_err(ContractError::AlreadyVoted)))
    );
}

#[test]
fn voted_shares_are_locked_until_voting_ends() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let other = Address::generate(&env);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    ctx.client.vote(&a, &id, &true);

    assert_eq!(
        ctx.client.try_transfer_shares(&a, &other, &50),
        Err(Ok(contract_err(ContractError::SharesLocked)))
    );
    at(&env, T0 + PERIOD);
    ctx.client.transfer_shares(&a, &other, &50);
    assert_eq!(ctx.client.get_shares(&other), 50);
}

#[test]
fn vote_after_period_is_rejected() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let b = holder(&ctx, 50);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    at(&env, T0 + PERIOD);
    assert_eq!(
        ctx.client.try_vote(&b, &id, &true),
        Err(Ok(contract_err(ContractError::VotingClosed)))
    );
}

#[test]
fn zero_share_holder_cannot_vote() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let outsider = Address::generate(&env);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    assert_eq!(
        ctx.client.try_vote(&outsider, &id, &true),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
}

#[test]
fn finalize_waits_for_voting_period_and_runs_once() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    ctx.client.vote(&a, &id, &true);

    assert_eq!(
        ctx.client.try_finalize_proposal(&id),
        Err(Ok(contract_err(ContractError::VotingStillOpen)))
    );
    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&id);
    assert_eq!(
        ctx.client.try_finalize_proposal(&id),
        Err(Ok(contract_err(ContractError::AlreadyFinalized)))
    );
}

#[test]
fn vote_history_records_each_vote_in_order() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 60);
    let b = holder(&ctx, 40);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    ctx.client.vote(&a, &id, &true);
    ctx.client.vote(&b, &id, &false);

    let votes = ctx.client.get_votes(&id);
    assert_eq!(votes.len(), 2);
    assert_eq!(votes.get(0).unwrap().voter, a);
    assert_eq!(votes.get(0).unwrap().weight, 60);
    assert!(votes.get(0).unwrap().support);
    assert_eq!(votes.get(1).unwrap().voter, b);
    assert!(!votes.get(1).unwrap().support);
    assert_eq!(ctx.client.get_proposal_count(), 1);
}

#[test]
fn vote_cap_is_enforced() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = holder(&ctx, 50);
    // Voters must hold shares when the proposal is created to carry any weight.
    let mut voters: Vec<Address> = Vec::new(&env);
    for _ in 0..=MAX_VOTES_PER_PROPOSAL {
        voters.push_back(holder(&ctx, 1));
    }
    let id = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    for i in 0..MAX_VOTES_PER_PROPOSAL {
        ctx.client.vote(&voters.get(i).unwrap(), &id, &true);
    }
    let extra = voters.get(MAX_VOTES_PER_PROPOSAL).unwrap();
    assert_eq!(
        ctx.client.try_vote(&extra, &id, &true),
        Err(Ok(contract_err(ContractError::TooManyVotes)))
    );
}

/// Issue #2110: 100 dust voters must not fill the cap against a large holder. Each
/// dust vote is rejected before it takes a slot, so the large holder can still vote.
#[test]
fn dust_voters_cannot_fill_the_cap_against_a_large_holder() {
    let env = Env::default();
    let ctx = setup(&env);
    let proposer = mint_paced(&ctx, 1_000);
    let large = mint_paced(&ctx, 10_000);
    let mut dust: Vec<Address> = Vec::new(&env);
    for _ in 0..100 {
        dust.push_back(mint_paced(&ctx, 1));
    }
    let id = ctx
        .client
        .create_proposal(&proposer, &title(&env), &param_kind(1));
    for voter in dust.iter() {
        assert_eq!(
            ctx.client.try_vote(&voter, &id, &false),
            Err(Ok(contract_err(ContractError::VoteWeightTooLow)))
        );
    }
    ctx.client.vote(&large, &id, &true);
    let votes = ctx.client.get_votes(&id);
    assert_eq!(votes.len(), 1);
    assert_eq!(votes.get(0).unwrap().voter, large);
    assert_eq!(ctx.client.get_proposal(&id).votes_for, 10_000);
}

/// Issue #2111: a vote refreshes the instance TTL, so governance state stays readable
/// past the TTL that `initialize` originally granted.
#[test]
fn vote_keeps_instance_state_alive_past_the_original_ttl() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let _b = holder(&ctx, 100);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));

    // Just inside the TTL granted at initialization, then vote to refresh it.
    env.ledger()
        .with_mut(|li| li.sequence_number += shared::TTL_TARGET - 20_000);
    ctx.client.vote(&a, &id, &true);

    // Past the original expiry. The vote's refresh keeps the instance live.
    env.ledger()
        .with_mut(|li| li.sequence_number += shared::TTL_TARGET - 20_000);
    assert_eq!(ctx.client.get_config(), config());
    assert_eq!(ctx.client.get_total_shares(), 200);
    assert_eq!(ctx.client.get_treasury_balance(), 0);
}

#[test]
fn funding_grant_debits_treasury_and_checks_budget_at_execution() {
    let env = Env::default();
    let ctx = setup(&env);
    ctx.client.fund_treasury(&ctx.admin, &500);
    let a = holder(&ctx, 100);
    let recipient = Address::generate(&env);

    let first = ctx.client.create_proposal(
        &a,
        &title(&env),
        &ProposalKind::Funding(recipient.clone(), 300),
    );
    ctx.client.vote(&a, &first, &true);
    let second =
        ctx.client
            .create_proposal(&a, &title(&env), &ProposalKind::Funding(recipient, 300));
    ctx.client.vote(&a, &second, &true);

    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&first);
    ctx.client.finalize_proposal(&second);

    ctx.client.execute_proposal(&first);
    assert_eq!(ctx.client.get_treasury_balance(), 200);
    assert_eq!(
        ctx.client.try_execute_proposal(&second),
        Err(Ok(contract_err(ContractError::InsufficientBudget)))
    );
    assert_eq!(ctx.client.get_treasury_balance(), 200);
}

#[test]
fn funding_execution_debits_treasury_ledger_and_emits_recipient() {
    let env = Env::default();
    let ctx = setup(&env);
    ctx.client.fund_treasury(&ctx.admin, &500);
    let a = holder(&ctx, 100);
    let recipient = Address::generate(&env);
    let id = ctx.client.create_proposal(
        &a,
        &title(&env),
        &ProposalKind::Funding(recipient.clone(), 120),
    );
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);

    // Balances before execution: nothing has been debited yet.
    assert_eq!(ctx.client.get_treasury_balance(), 500);
    assert_eq!(ctx.client.get_shares(&recipient), 0);

    ctx.client.execute_proposal(&id);

    // The GOV_FUND event carries the recipient and amount for off-chain payout.
    let fund_event = env
        .events()
        .all()
        .iter()
        .find(|(c, _, _)| *c == ctx.client.address);
    let (_, topics, data) = fund_event.expect("GOV_FUND event emitted");
    assert_eq!(topics.len(), 2);
    assert_eq!(
        Symbol::try_from_val(&env, &topics.get(0).unwrap()).unwrap(),
        symbol_short!("GOV_FUND")
    );
    assert_eq!(
        u64::try_from_val(&env, &topics.get(1).unwrap()).unwrap(),
        id
    );
    assert_eq!(
        <(Address, u64)>::try_from_val(&env, &data).unwrap(),
        (recipient.clone(), 120u64)
    );

    // Ledger is debited by exactly the grant amount, and the tokens reached the recipient.
    assert_eq!(ctx.client.get_treasury_balance(), 380);
    assert_eq!(token_balance(&ctx, &recipient), 120);
    // The grant does not change the recipient's voting shares.
    assert_eq!(ctx.client.get_shares(&recipient), 0);
    assert_eq!(ctx.client.get_total_shares(), 100);
    // The grant is recorded in the proposal as executed.
    assert_eq!(
        ctx.client.get_proposal(&id).status,
        ProposalStatus::Executed
    );
}

#[test]
fn execution_waits_for_delay_after_finalization() {
    const DELAY: u64 = 500;
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = T0);
    let admin = Address::generate(&env);
    let id_contract = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id_contract);
    let mut cfg = config();
    cfg.execution_delay_secs = DELAY;
    client.initialize(&admin, &cfg);
    let ctx = Ctx {
        env: &env,
        client,
        admin,
        token: Address::generate(&env),
    };

    let a = holder(&ctx, 100);
    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);
    assert_eq!(ctx.client.get_proposal(&id).finalized_at, T0 + PERIOD);

    // Early execution is rejected and leaves the parameter untouched.
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ExecutionDelayActive)))
    );
    at(&env, T0 + PERIOD + DELAY - 1);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ExecutionDelayActive)))
    );
    assert_eq!(ctx.client.get_parameter(&symbol_short!("FEE_BPS")), None);

    // Once the delay has elapsed, execution succeeds.
    at(&env, T0 + PERIOD + DELAY);
    ctx.client.execute_proposal(&id);
    assert_eq!(
        ctx.client.get_parameter(&symbol_short!("FEE_BPS")),
        Some(25)
    );
}

#[test]
fn passed_proposal_expires_after_execution_window() {
    const DELAY: u64 = 500;
    const WINDOW: u64 = 300;
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = T0);
    let admin = Address::generate(&env);
    let id_contract = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id_contract);
    let mut cfg = config();
    cfg.execution_delay_secs = DELAY;
    cfg.execution_window_secs = WINDOW;
    client.initialize(&admin, &cfg);
    let ctx = Ctx {
        env: &env,
        client,
        admin,
        token: Address::generate(&env),
    };

    let a = holder(&ctx, 100);
    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);
    let expires_at = T0 + PERIOD + DELAY + WINDOW;

    // The last second of the window still allows execution.
    at(&env, expires_at - 1);
    ctx.client.execute_proposal(&id);
    assert_eq!(
        ctx.client.get_parameter(&symbol_short!("FEE_BPS")),
        Some(25)
    );
    assert_eq!(
        ctx.client.get_proposal(&id).status,
        ProposalStatus::Executed
    );
}

#[test]
fn execution_after_window_fails_with_proposal_expired() {
    const DELAY: u64 = 500;
    const WINDOW: u64 = 300;
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = T0);
    let admin = Address::generate(&env);
    let id_contract = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id_contract);
    let mut cfg = config();
    cfg.execution_delay_secs = DELAY;
    cfg.execution_window_secs = WINDOW;
    client.initialize(&admin, &cfg);
    let ctx = Ctx {
        env: &env,
        client,
        admin,
        token: Address::generate(&env),
    };

    let a = holder(&ctx, 100);
    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);

    // Exactly at the end of the window, the proposal has expired.
    let expires_at = T0 + PERIOD + DELAY + WINDOW;
    at(&env, expires_at);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalExpired)))
    );
    // Later attempts also fail, and the parameter is never applied.
    at(&env, expires_at + 10_000);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalExpired)))
    );
    assert_eq!(ctx.client.get_parameter(&symbol_short!("FEE_BPS")), None);
    assert_eq!(
        ctx.client.get_proposal(&id).status,
        ProposalStatus::Passed
    );
}

#[test]
fn config_proposal_updates_governance_settings() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let mut next = config();
    next.voting_period_secs = 2 * PERIOD;
    next.quorum_bps = 5_000;
    next.approval_threshold_bps = 6_000;
    next.execution_delay_secs = 77;

    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &ProposalKind::Config(next.clone()));
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);
    ctx.client.execute_proposal(&id);

    assert_eq!(ctx.client.get_config(), next);
}

/// Latest event whose topics equal `topics`, as `(proposal_id, before, after)`-style data.
fn last_event_data(env: &Env, topics: soroban_sdk::Vec<soroban_sdk::Val>) -> soroban_sdk::Val {
    let events = env.events().all();
    events
        .iter()
        .rfind(|(_, t, _)| *t == topics)
        .expect("expected event with matching topics")
        .2
}

#[test]
fn initialize_emits_config_with_no_previous_value() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id);
    client.initialize(&admin, &config());

    // `env.events()` only covers the most recent invocation, so read it right after `initialize`.
    let topics = soroban_sdk::Vec::from_array(&env, [CONFIG_TOPIC.into_val(&env)]);
    let data = last_event_data(&env, topics);
    let payload: (Option<u64>, Option<GovernanceConfig>, GovernanceConfig) = data.into_val(&env);
    assert_eq!(payload, (None, None, config()));
    assert_eq!(client.get_config(), config());
}

#[test]
fn config_proposal_emits_previous_and_new_config() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let mut next = config();
    next.quorum_bps = 3_000;
    next.execution_delay_secs = 5;

    let id = ctx
        .client
        .create_proposal(&a, &title(&env), &ProposalKind::Config(next.clone()));
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&id);
    ctx.client.execute_proposal(&id);

    let topics = soroban_sdk::Vec::from_array(&env, [CONFIG_TOPIC.into_val(&env)]);
    let data = last_event_data(&env, topics);
    let payload: (Option<u64>, Option<GovernanceConfig>, GovernanceConfig) = data.into_val(&env);
    assert_eq!(payload, (Some(id), Some(config()), next));
}

#[test]
fn parameter_writes_emit_previous_and_new_values() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let name = symbol_short!("FEE_BPS");
    let topics =
        soroban_sdk::Vec::from_array(&env, [PARAM_TOPIC.into_val(&env), name.into_val(&env)]);

    // First write: the parameter had no previous value.
    let first = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    ctx.client.vote(&a, &first, &true);
    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&first);
    ctx.client.execute_proposal(&first);
    let payload: (u64, Option<u64>, u64) = last_event_data(&env, topics.clone()).into_val(&env);
    assert_eq!(payload, (first, None, 25));

    // Second write: the previous value is the one set by the first proposal.
    let second = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(40));
    ctx.client.vote(&a, &second, &true);
    at(&env, T0 + 2 * PERIOD);
    ctx.client.finalize_proposal(&second);
    ctx.client.execute_proposal(&second);
    let payload: (u64, Option<u64>, u64) = last_event_data(&env, topics).into_val(&env);
    assert_eq!(payload, (second, Some(25), 40));
}

#[test]
fn treasury_counter_matches_token_balance_through_funding_and_grants() {
    let env = Env::default();
    let ctx = setup(&env);
    let contract = ctx.client.address.clone();
    let a = holder(&ctx, 100);
    let recipient = Address::generate(&env);

    // Each step checks that the counter equals the contract's token balance.
    let check = |ctx: &Ctx| {
        assert_eq!(
            ctx.client.get_treasury_balance() as i128,
            token_balance(ctx, &contract)
        );
    };
    check(&ctx);

    ctx.client.fund_treasury(&ctx.admin, &500);
    check(&ctx);
    assert_eq!(token_balance(&ctx, &ctx.admin), ADMIN_FUNDS - 500);

    let id = ctx.client.create_proposal(
        &a,
        &title(&env),
        &ProposalKind::Funding(recipient.clone(), 120),
    );
    ctx.client.vote(&a, &id, &true);
    at(&env, T0 + PERIOD);
    ctx.client.finalize_proposal(&id);
    ctx.client.execute_proposal(&id);
    check(&ctx);
    assert_eq!(ctx.client.get_treasury_balance(), 380);
    assert_eq!(token_balance(&ctx, &recipient), 120);

    ctx.client.fund_treasury(&ctx.admin, &80);
    check(&ctx);
}

#[test]
fn fund_treasury_requires_a_configured_token() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let id = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id);
    client.initialize(&admin, &config());

    assert_eq!(
        client.try_fund_treasury(&admin, &5),
        Err(Ok(contract_err(ContractError::TokenNotConfigured)))
    );
    assert_eq!(client.get_treasury_balance(), 0);
}

#[test]
fn token_can_only_change_while_treasury_is_empty() {
    let env = Env::default();
    let ctx = setup(&env);
    let other_token = env
        .register_stellar_asset_contract_v2(ctx.admin.clone())
        .address();
    let stranger = Address::generate(&env);

    assert_eq!(
        ctx.client.try_set_token(&stranger, &other_token),
        Err(Ok(contract_err(ContractError::UnauthorizedAdmin)))
    );

    ctx.client.fund_treasury(&ctx.admin, &1);
    assert_eq!(
        ctx.client.try_set_token(&ctx.admin, &other_token),
        Err(Ok(contract_err(ContractError::TreasuryNotEmpty)))
    );
}

/// Creates a proposal to set FEE_BPS to `value`, votes it through and finalizes it as Passed.
fn passed_param_proposal(ctx: &Ctx, value: u64) -> u64 {
    let a = holder(ctx, 100);
    let id = ctx
        .client
        .create_proposal(&a, &title(ctx.env), &param_kind(value));
    ctx.client.vote(&a, &id, &true);
    at(ctx.env, ctx.env.ledger().timestamp() + PERIOD);
    assert_eq!(ctx.client.finalize_proposal(&id), ProposalStatus::Passed);
    id
}

fn guardian_set(ctx: &Ctx, count: u32) -> soroban_sdk::Vec<Address> {
    let mut guardians = soroban_sdk::Vec::new(ctx.env);
    for _ in 0..count {
        guardians.push_back(Address::generate(ctx.env));
    }
    guardians
}

#[test]
fn guardian_multisig_cancels_passed_proposal_and_emits_event() {
    let env = Env::default();
    let ctx = setup(&env);
    let guardians = guardian_set(&ctx, 3);
    ctx.client.set_guardians(&ctx.admin, &guardians, &2);
    let id = passed_param_proposal(&ctx, 25);

    let signers =
        soroban_sdk::Vec::from_array(&env, [guardians.get(0).unwrap(), guardians.get(2).unwrap()]);
    let reason = String::from_str(&env, "Fee change is harmful");
    ctx.client.cancel_passed_proposal(&id, &signers, &reason);

    // `env.events()` only covers the most recent invocation, so read it before any other call.
    let topics =
        soroban_sdk::Vec::from_array(&env, [CANCEL_TOPIC.into_val(&env), id.into_val(&env)]);
    let payload: (soroban_sdk::Vec<Address>, String) = last_event_data(&env, topics).into_val(&env);
    assert_eq!(payload, (signers.clone(), reason.clone()));
    assert_eq!(
        ctx.client.get_proposal(&id).status,
        ProposalStatus::Cancelled
    );

    // A cancelled proposal cannot be executed, and the parameter stays unset.
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalCancelled)))
    );
    assert_eq!(ctx.client.get_parameter(&symbol_short!("FEE_BPS")), None);
    // Cancelling again is rejected.
    assert_eq!(
        ctx.client.try_cancel_passed_proposal(
            &id,
            &signers_of(&env, &guardians, 2),
            &String::from_str(&env, "again")
        ),
        Err(Ok(contract_err(ContractError::ProposalCancelled)))
    );
}

fn signers_of(
    env: &Env,
    guardians: &soroban_sdk::Vec<Address>,
    n: u32,
) -> soroban_sdk::Vec<Address> {
    let mut out = soroban_sdk::Vec::new(env);
    for i in 0..n {
        out.push_back(guardians.get(i).unwrap());
    }
    out
}

#[test]
fn cancel_requires_threshold_of_distinct_guardians() {
    let env = Env::default();
    let ctx = setup(&env);
    let guardians = guardian_set(&ctx, 3);
    ctx.client.set_guardians(&ctx.admin, &guardians, &2);
    let id = passed_param_proposal(&ctx, 25);
    let reason = String::from_str(&env, "harm");
    let outsider = Address::generate(&env);

    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&id, &signers_of(&env, &guardians, 1), &reason),
        Err(Ok(contract_err(ContractError::GuardianThresholdNotMet)))
    );
    let not_a_guardian = soroban_sdk::Vec::from_array(&env, [guardians.get(0).unwrap(), outsider]);
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&id, &not_a_guardian, &reason),
        Err(Ok(contract_err(ContractError::NotGuardian)))
    );
    // One guardian signing twice does not count as two.
    let duplicated =
        soroban_sdk::Vec::from_array(&env, [guardians.get(0).unwrap(), guardians.get(0).unwrap()]);
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&id, &duplicated, &reason),
        Err(Ok(contract_err(ContractError::NotGuardian)))
    );
    assert_eq!(ctx.client.get_proposal(&id).status, ProposalStatus::Passed);
}

#[test]
fn cancel_requires_a_reason_and_configured_guardians() {
    let env = Env::default();
    let ctx = setup(&env);
    let id = passed_param_proposal(&ctx, 25);
    let guardians = guardian_set(&ctx, 1);

    assert_eq!(
        ctx.client.try_cancel_passed_proposal(
            &id,
            &signers_of(&env, &guardians, 1),
            &String::from_str(&env, "reason"),
        ),
        Err(Ok(contract_err(ContractError::GuardiansNotConfigured)))
    );

    ctx.client.set_guardians(&ctx.admin, &guardians, &1);
    assert_eq!(
        ctx.client.try_cancel_passed_proposal(
            &id,
            &signers_of(&env, &guardians, 1),
            &String::from_str(&env, ""),
        ),
        Err(Ok(contract_err(ContractError::ReasonRequired)))
    );
    let too_long = String::from_bytes(&env, &[b'x'; (MAX_CANCEL_REASON_LEN + 1) as usize]);
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&id, &signers_of(&env, &guardians, 1), &too_long),
        Err(Ok(contract_err(ContractError::ReasonRequired)))
    );
}

#[test]
fn cancel_only_applies_to_passed_proposals() {
    let env = Env::default();
    let ctx = setup(&env);
    let guardians = guardian_set(&ctx, 1);
    ctx.client.set_guardians(&ctx.admin, &guardians, &1);
    let signers = signers_of(&env, &guardians, 1);
    let reason = String::from_str(&env, "harm");

    // Still active: voting has not been finalized.
    let a = holder(&ctx, 100);
    let active = ctx
        .client
        .create_proposal(&a, &title(&env), &param_kind(25));
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&active, &signers, &reason),
        Err(Ok(contract_err(ContractError::ProposalNotPassed)))
    );

    // Rejected: no votes were cast, so turnout never reaches quorum.
    at(&env, ctx.env.ledger().timestamp() + PERIOD);
    assert_eq!(
        ctx.client.finalize_proposal(&active),
        ProposalStatus::NoQuorum
    );
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&active, &signers, &reason),
        Err(Ok(contract_err(ContractError::ProposalNotPassed)))
    );

    // Executed: too late to cancel.
    let done = passed_param_proposal(&ctx, 30);
    ctx.client.execute_proposal(&done);
    assert_eq!(
        ctx.client
            .try_cancel_passed_proposal(&done, &signers, &reason),
        Err(Ok(contract_err(ContractError::AlreadyExecuted)))
    );
}

#[test]
fn cancel_is_allowed_during_execution_delay() {
    const DELAY: u64 = 500;
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|li| li.timestamp = T0);
    let admin = Address::generate(&env);
    let id_contract = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &id_contract);
    let mut cfg = config();
    cfg.execution_delay_secs = DELAY;
    client.initialize(&admin, &cfg);
    let ctx = Ctx {
        env: &env,
        client,
        admin,
        token: Address::generate(&env),
    };
    let guardians = guardian_set(&ctx, 1);
    ctx.client.set_guardians(&ctx.admin, &guardians, &1);
    let id = passed_param_proposal(&ctx, 25);

    // The delay is still running, and the guardian can already cancel.
    ctx.client.cancel_passed_proposal(
        &id,
        &signers_of(&env, &guardians, 1),
        &String::from_str(&env, "harm"),
    );
    at(&env, T0 + PERIOD + DELAY);
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalCancelled)))
    );
}

#[test]
fn guardian_set_is_admin_only_and_validated() {
    let env = Env::default();
    let ctx = setup(&env);
    let guardians = guardian_set(&ctx, 2);
    let stranger = Address::generate(&env);

    assert_eq!(
        ctx.client.try_set_guardians(&stranger, &guardians, &1),
        Err(Ok(contract_err(ContractError::UnauthorizedAdmin)))
    );
    let empty = soroban_sdk::Vec::<Address>::new(&env);
    assert_eq!(
        ctx.client.try_set_guardians(&ctx.admin, &empty, &1),
        Err(Ok(contract_err(ContractError::InvalidGuardianSet)))
    );
    assert_eq!(
        ctx.client.try_set_guardians(&ctx.admin, &guardians, &0),
        Err(Ok(contract_err(ContractError::InvalidGuardianSet)))
    );
    assert_eq!(
        ctx.client.try_set_guardians(&ctx.admin, &guardians, &3),
        Err(Ok(contract_err(ContractError::InvalidGuardianSet)))
    );
    let dup =
        soroban_sdk::Vec::from_array(&env, [guardians.get(0).unwrap(), guardians.get(0).unwrap()]);
    assert_eq!(
        ctx.client.try_set_guardians(&ctx.admin, &dup, &1),
        Err(Ok(contract_err(ContractError::InvalidGuardianSet)))
    );
    let too_many = guardian_set(&ctx, MAX_GUARDIANS + 1);
    assert_eq!(
        ctx.client.try_set_guardians(&ctx.admin, &too_many, &1),
        Err(Ok(contract_err(ContractError::InvalidGuardianSet)))
    );
}

#[test]
fn config_proposal_rejects_invalid_settings() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);

    let mut zero_period = config();
    zero_period.voting_period_secs = 0;
    assert_eq!(
        ctx.client
            .try_create_proposal(&a, &title(&env), &ProposalKind::Config(zero_period)),
        Err(Ok(contract_err(ContractError::InvalidConfig)))
    );

    let mut over_quorum = config();
    over_quorum.quorum_bps = 10_001;
    assert_eq!(
        ctx.client
            .try_create_proposal(&a, &title(&env), &ProposalKind::Config(over_quorum)),
        Err(Ok(contract_err(ContractError::InvalidConfig)))
    );

    let mut zero_window = config();
    zero_window.execution_window_secs = 0;
    assert_eq!(
        ctx.client
            .try_create_proposal(&a, &title(&env), &ProposalKind::Config(zero_window)),
        Err(Ok(contract_err(ContractError::InvalidConfig)))
    );

    // Rejected proposals do not change the stored configuration.
    assert_eq!(ctx.client.get_config(), config());
    assert_eq!(ctx.client.get_proposal_count(), 0);
}

#[test]
fn execute_requires_finalized_pass() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 50);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    assert_eq!(
        ctx.client.try_execute_proposal(&id),
        Err(Ok(contract_err(ContractError::ProposalNotPassed)))
    );
}

#[test]
fn shares_received_after_creation_carry_no_vote_weight() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));

    // Shares transferred in after creation are not part of the snapshot.
    let late = Address::generate(&env);
    ctx.client.transfer_shares(&a, &late, &60);
    assert_eq!(
        ctx.client.try_vote(&late, &id, &true),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );

    // The original holder votes with the snapshot balance, not the reduced live one.
    ctx.client.vote(&a, &id, &true);
    assert_eq!(ctx.client.get_proposal(&id).votes_for, 100);
    assert_eq!(ctx.client.get_votes(&id).get(0).unwrap().weight, 100);
}

#[test]
fn inbound_transfer_after_creation_does_not_change_vote_weight() {
    let env = Env::default();
    let ctx = setup(&env);
    let voter = holder(&ctx, 50);
    let id = ctx
        .client
        .create_proposal(&voter, &title(&env), &param_kind(1));

    // A third party sends a share to the voter after creation. The vote still
    // counts only the snapshot balance, and the voter cannot be locked out.
    let dust_sender = holder(&ctx, 1);
    ctx.client.transfer_shares(&dust_sender, &voter, &1);
    ctx.client.vote(&voter, &id, &true);
    assert_eq!(ctx.client.get_proposal(&id).votes_for, 50);
}

#[test]
fn shares_sent_after_creation_still_count_once_for_the_sender() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 100);
    let b = Address::generate(&env);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));

    // `a` sends 60 to `b` after creation. Both sides together carry the
    // snapshot total exactly once: `a` votes 100, `b` gets no weight.
    ctx.client.transfer_shares(&a, &b, &60);
    ctx.client.vote(&a, &id, &true);
    assert_eq!(
        ctx.client.try_vote(&b, &id, &true),
        Err(Ok(contract_err(ContractError::InsufficientShares)))
    );
    assert_eq!(ctx.client.get_proposal(&id).total_shares_snapshot, 100);
    assert_eq!(ctx.client.get_proposal(&id).votes_for, 100);
}

#[test]
fn snapshot_weight_spans_multiple_changes_after_creation() {
    let env = Env::default();
    let ctx = setup(&env);
    let a = holder(&ctx, 40);
    let id = ctx.client.create_proposal(&a, &title(&env), &param_kind(1));
    // Several changes to the same holder after creation; weight must still be 40.
    let b = Address::generate(&env);
    ctx.client.mint_shares(&ctx.admin, &a, &10);
    ctx.client.transfer_shares(&a, &b, &20);
    ctx.client.mint_shares(&ctx.admin, &a, &5);
    ctx.client.vote(&a, &id, &false);
    assert_eq!(ctx.client.get_proposal(&id).votes_against, 40);
}

mod outcome_properties {
    use super::*;
    use proptest::prelude::*;

    const MAX_COUNT: u64 = u32::MAX as u64;

    fn bps() -> impl Strategy<Value = u32> {
        1u32..=10_000
    }

    proptest! {
        /// Additional yes votes never turn a Passed proposal into Rejected (or NoQuorum).
        #[test]
        fn extra_yes_votes_never_unpass(
            votes_for in 0..=MAX_COUNT,
            votes_against in 0..=MAX_COUNT,
            extra_yes in 0..=MAX_COUNT,
            total in 0..=MAX_COUNT,
            quorum_bps in bps(),
            approval_bps in bps(),
        ) {
            let before = outcome(votes_for, votes_against, total, quorum_bps, approval_bps);
            if before == ProposalStatus::Passed {
                let after = outcome(
                    votes_for + extra_yes,
                    votes_against,
                    total,
                    quorum_bps,
                    approval_bps,
                );
                prop_assert_eq!(after, ProposalStatus::Passed);
            }
        }

        /// Turnout exactly at `ceil(total * quorum / 10_000)` meets quorum; one vote fewer does not.
        #[test]
        fn quorum_holds_exactly_at_boundary(
            total in 0..=MAX_COUNT,
            quorum_bps in bps(),
            approval_bps in bps(),
        ) {
            let bps_total = BPS as u128;
            let needed = ((total as u128) * (quorum_bps as u128)).div_ceil(bps_total).max(1) as u64;

            // All votes in favour, so approval is never the reason for the result.
            prop_assert_ne!(
                outcome(needed, 0, total, quorum_bps, approval_bps),
                ProposalStatus::NoQuorum
            );
            if needed > 1 {
                prop_assert_eq!(
                    outcome(needed - 1, 0, total, quorum_bps, approval_bps),
                    ProposalStatus::NoQuorum
                );
            }
        }

        /// With zero total shares, quorum is met by any vote at all and never by none.
        #[test]
        fn zero_total_shares(
            votes_for in 0..=MAX_COUNT,
            votes_against in 0..=MAX_COUNT,
            quorum_bps in bps(),
            approval_bps in bps(),
        ) {
            let status = outcome(votes_for, votes_against, 0, quorum_bps, approval_bps);
            if votes_for + votes_against == 0 {
                prop_assert_eq!(status, ProposalStatus::NoQuorum);
            } else {
                prop_assert!(
                    status == ProposalStatus::Passed || status == ProposalStatus::Rejected
                );
            }
        }
    }
}
