//! Criterion benchmarks for `submit_timestamp`, `renew_timestamp`, `vote` and
//! `finalize_proposal` at their maximum input sizes (issue #2209).
//!
//! * `submit_timestamp` — a single write path with Ed25519 verification; measured once per record.
//! * `renew_timestamp` — extends a record that already has `MAX_RENEWALS_PER_RECORD - 1`
//!   renewals, so the renewal vector is at its largest.
//! * `vote` — cast the final vote on a proposal whose `Votes` vector already holds
//!   `MAX_VOTES_PER_PROPOSAL - 1` entries, exercising the full duplicate-vote scan.
//! * `finalize_proposal` — finalise a proposal that received `MAX_VOTES_PER_PROPOSAL` votes.

use criterion::{black_box, criterion_group, criterion_main, BatchSize, Criterion};
use governance::{
    Governance, GovernanceClient, GovernanceConfig, ProposalKind, MAX_VOTES_PER_PROPOSAL,
};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    Address, Env, String, Symbol,
};
use timestamping::{
    Timestamping, TimestampingClient, MAX_RENEWALS_PER_RECORD,
};

// ---------------------------------------------------------------------------
// Helpers shared by the two timestamping benchmarks
// ---------------------------------------------------------------------------

/// A synthetic "authority key" (32 bytes) and "signature" (64 bytes) that pass
/// the Ed25519 path in test mode. The SDK's `Env::default()` with
/// `mock_all_auths()` does not invoke the host crypto functions, so the actual
/// bytes do not need to represent a valid key pair. We use fixed byte arrays so
/// every benchmark iteration starts from the same state.
fn dummy_key(env: &Env) -> soroban_sdk::BytesN<32> {
    soroban_sdk::BytesN::from_array(env, &[0xABu8; 32])
}
fn dummy_sig(env: &Env) -> soroban_sdk::BytesN<64> {
    soroban_sdk::BytesN::from_array(env, &[0xCDu8; 64])
}
fn dummy_hash(env: &Env) -> soroban_sdk::BytesN<32> {
    // Must not be all-zeros (the contract rejects the zero hash).
    soroban_sdk::BytesN::from_array(env, &[0x01u8; 32])
}

fn setup_timestamping(env: &Env) -> (Address, TimestampingClient) {
    let admin = Address::generate(env);
    let contract_id = env.register(Timestamping, ());
    let client = TimestampingClient::new(env, &contract_id);

    // Record validity: 5 years; authority valid for 10 years from ledger time 1000.
    client
        .initialize(
            &admin,
            &(5 * 365 * 24 * 60 * 60u64),
            &None::<u64>,
        )
        .unwrap();

    let valid_until = env.ledger().timestamp() + 10 * 365 * 24 * 60 * 60;
    client
        .add_authority(&admin, &dummy_key(env), &valid_until)
        .unwrap();

    (admin, client)
}

// ---------------------------------------------------------------------------
// submit_timestamp
// ---------------------------------------------------------------------------

fn setup_submit(env: &Env) -> TimestampingClient {
    let (_admin, client) = setup_timestamping(env);
    client
}

fn bench_submit_timestamp(c: &mut Criterion) {
    c.bench_function("timestamping/submit_timestamp", |b| {
        b.iter_batched(
            || {
                let env = Env::default();
                env.mock_all_auths();
                env.ledger().with_mut(|l| l.timestamp = 1_000);
                let client = setup_submit(&env);
                (env, client)
            },
            |(env, client)| {
                black_box(
                    client
                        .submit_timestamp(
                            &1u64,
                            &dummy_hash(&env),
                            &1_000u64,
                            &dummy_key(&env),
                            &dummy_sig(&env),
                        )
                        .unwrap(),
                );
            },
            BatchSize::SmallInput,
        );
    });
}

// ---------------------------------------------------------------------------
// renew_timestamp  (renewal vector at MAX_RENEWALS_PER_RECORD - 1 entries)
// ---------------------------------------------------------------------------

fn setup_renew(env: &Env) -> TimestampingClient {
    let (admin, client) = setup_timestamping(env);

    // Submit the initial timestamp.
    client
        .submit_timestamp(
            &1u64,
            &dummy_hash(env),
            &1_000u64,
            &dummy_key(env),
            &dummy_sig(env),
        )
        .unwrap();

    // Add `MAX_RENEWALS_PER_RECORD - 1` renewals so the vector is full minus one.
    for i in 1..(MAX_RENEWALS_PER_RECORD as u64) {
        let ts = 1_000 + i * 100;
        env.ledger().with_mut(|l| l.timestamp = ts);
        client
            .renew_timestamp(&1u64, &ts, &dummy_key(env), &dummy_sig(env))
            .unwrap();
    }

    let _ = admin; // keep alive
    client
}

fn bench_renew_timestamp(c: &mut Criterion) {
    c.bench_function(
        &format!(
            "timestamping/renew_timestamp/renewals_at_max_minus_1 ({})",
            MAX_RENEWALS_PER_RECORD - 1
        ),
        |b| {
            b.iter_batched(
                || {
                    let env = Env::default();
                    env.mock_all_auths();
                    env.ledger().with_mut(|l| l.timestamp = 1_000);
                    let client = setup_renew(&env);
                    (env, client)
                },
                |(env, client)| {
                    let final_ts = 1_000 + MAX_RENEWALS_PER_RECORD as u64 * 100;
                    env.ledger().with_mut(|l| l.timestamp = final_ts);
                    black_box(
                        client
                            .renew_timestamp(
                                &1u64,
                                &final_ts,
                                &dummy_key(&env),
                                &dummy_sig(&env),
                            )
                            .unwrap(),
                    );
                },
                BatchSize::SmallInput,
            );
        },
    );
}

// ---------------------------------------------------------------------------
// Governance helpers
// ---------------------------------------------------------------------------

fn gov_config() -> GovernanceConfig {
    GovernanceConfig {
        voting_period_secs: 3_600,
        quorum_bps: 1,
        approval_threshold_bps: 5_000,
        min_proposal_shares: 1,
        execution_delay_secs: 0,
        execution_window_secs: 86_400,
    }
}

/// Initialise a governance contract, mint shares to `n_voters` voters, and
/// create a proposal.  Returns `(env, client, voters, proposal_id)`.
fn setup_governance(
    n_voters: u32,
) -> (Env, GovernanceClient<'static>, Vec<Address>, u64) {
    // A `'static` env lives as long as the bench closure, so the client borrow
    // is valid for the full `iter_batched` lifetime.
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = 86_401); // past one MINT_EPOCH_SECS

    let admin = Address::generate(&env);
    let contract_id = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &contract_id);
    client.initialize(&admin, &gov_config());

    // Mint shares one at a time (bounded by the per-epoch cap).
    // Each voter gets 1 share.  We advance the ledger by one epoch between
    // mints so the epoch cap never blocks us.
    let mut voters = Vec::with_capacity(n_voters as usize);
    for i in 0..n_voters {
        let voter = Address::generate(&env);
        env.ledger()
            .with_mut(|l| l.timestamp = 86_401 + (i as u64 + 1) * 86_400);
        client.mint_shares(&admin, &voter, &1u64);
        voters.push(voter);
    }

    // Advance ledger so proposal eligibility uses the balances just minted.
    env.ledger().with_mut(|l| {
        l.timestamp = 86_401 + (n_voters as u64 + 1) * 86_400;
    });
    let proposer = voters[0].clone();
    let proposal_id = client.create_proposal(
        &proposer,
        &String::from_str(&env, "bench proposal"),
        &ProposalKind::Parameter(Symbol::new(&env, "FEE_BPS"), 100u64),
    );

    (env, client, voters, proposal_id)
}

// ---------------------------------------------------------------------------
// vote  (cast the final vote; `MAX_VOTES_PER_PROPOSAL - 1` already recorded)
// ---------------------------------------------------------------------------

fn bench_vote(c: &mut Criterion) {
    c.bench_function(
        &format!(
            "governance/vote/final_slot (max={})",
            MAX_VOTES_PER_PROPOSAL
        ),
        |b| {
            b.iter_batched(
                || {
                    let n = MAX_VOTES_PER_PROPOSAL;
                    let (env, client, voters, proposal_id) = setup_governance(n);
                    // Cast the first n-1 votes so the last one exercises the full scan.
                    for voter in voters.iter().take((n - 1) as usize) {
                        client.vote(voter, &proposal_id, &true);
                    }
                    let last_voter = voters[voters.len() - 1].clone();
                    (env, client, proposal_id, last_voter)
                },
                |(_env, client, proposal_id, last_voter)| {
                    black_box(client.vote(&last_voter, &proposal_id, &true));
                },
                BatchSize::SmallInput,
            );
        },
    );
}

// ---------------------------------------------------------------------------
// finalize_proposal  (all `MAX_VOTES_PER_PROPOSAL` votes already cast)
// ---------------------------------------------------------------------------

fn bench_finalize_proposal(c: &mut Criterion) {
    c.bench_function(
        &format!(
            "governance/finalize_proposal/max_votes ({})",
            MAX_VOTES_PER_PROPOSAL
        ),
        |b| {
            b.iter_batched(
                || {
                    let n = MAX_VOTES_PER_PROPOSAL;
                    let (env, client, voters, proposal_id) = setup_governance(n);
                    for voter in voters.iter().take(n as usize) {
                        client.vote(voter, &proposal_id, &true);
                    }
                    // Advance past the voting period so finalize_proposal succeeds.
                    env.ledger().with_mut(|l| l.timestamp += 3_601);
                    (env, client, proposal_id)
                },
                |(_env, client, proposal_id)| {
                    black_box(client.finalize_proposal(&proposal_id));
                },
                BatchSize::SmallInput,
            );
        },
    );
}

criterion_group!(
    timestamping_governance_benches,
    bench_submit_timestamp,
    bench_renew_timestamp,
    bench_vote,
    bench_finalize_proposal,
);
criterion_main!(timestamping_governance_benches);
