//! Fuzz target for governance vote, share-transfer and finalize sequences.
//!
//! Votes, finalization and execution share the proposal, lock and vote-record
//! keys. This target drives a random stream of share mints, share transfers,
//! proposal creation, votes, finalize calls and clock advances, and checks these
//! invariants against a model of the successful operations:
//!
//!   * **one vote per account per proposal** — an account's weight is counted at
//!     most once. The set of recorded voters on each proposal is unique and equals
//!     the set of votes the model saw succeed.
//!   * **tallies match the vote records** — `votes_for` and `votes_against` equal
//!     the sums of the recorded weights for each side.
//!   * **voted shares stay locked until voting ends** — after an account votes, a
//!     transfer of its shares succeeds only once the clock has reached the end of
//!     the voting period of every proposal it voted on.
//!   * **votes only land while voting is open** — a successful vote happens before
//!     `voting_ends_at`, and a successful finalize happens at or after it.
//!
//! A failing assertion means the contract let a holder count twice, let locked
//! shares move, or accepted a vote or finalize outside its window.
//!
//! # Usage
//!
//! ```bash
//! cd fuzz && cargo fuzz run governance_vote_fuzz -- -max_total_time=7200
//! ```

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use std::collections::BTreeSet;

/// Cap on operations per fuzz iteration so each run is bounded.
const MAX_OPS: usize = 48;
/// Distinct holders; every op indexes into this set.
const ACTOR_COUNT: usize = 4;
/// Ledger time at the start of each run.
const T0: u64 = 10_000;
/// Voting period in seconds. Short, so the clock advances can close it.
const VOTING_PERIOD: u64 = 1_000;

/// A single randomized operation against the governance contract.
#[derive(Arbitrary, Debug)]
enum Op {
    /// Admin mints voting shares to an actor. Amount is forced to at least 1.
    Mint { actor: u8, amount: u16 },
    /// Actor transfers shares to another actor.
    Transfer { from: u8, to: u8, amount: u16 },
    /// Actor creates a parameter proposal.
    Propose { actor: u8, value: u16 },
    /// Actor votes on a proposal, indexed modulo the proposal count.
    Vote {
        actor: u8,
        proposal: u8,
        support: bool,
    },
    /// Advance the ledger clock.
    Advance { secs: u16 },
    /// Finalize a proposal, indexed modulo the proposal count.
    Finalize { proposal: u8 },
}

fuzz_target!(|ops: Vec<Op>| {
    use governance::{
        Governance, GovernanceClient, GovernanceConfig, ProposalKind, ProposalStatus,
    };
    use soroban_sdk::{
        symbol_short,
        testutils::{Address as _, Ledger},
        Address, Env, String,
    };

    let env = Env::default();
    env.mock_all_auths();
    // Many host calls run per iteration; an unlimited budget keeps exhaustion from
    // masquerading as an invariant failure.
    env.cost_estimate().budget().reset_unlimited();
    env.ledger().with_mut(|l| l.timestamp = T0);

    let admin = Address::generate(&env);
    let contract_id = env.register(Governance, ());
    let client = GovernanceClient::new(&env, &contract_id);
    client.initialize(
        &admin,
        &GovernanceConfig {
            voting_period_secs: VOTING_PERIOD,
            quorum_bps: 1_000,
            approval_threshold_bps: 5_000,
            min_proposal_shares: 1,
            execution_delay_secs: 0,
        },
    );

    let actors: [Address; ACTOR_COUNT] = core::array::from_fn(|_| Address::generate(&env));

    // Model of successful operations. Only these are used to judge the contract.
    // `locked_until[i]` is the latest voting end among proposals actor `i` voted on.
    let mut locked_until = [0u64; ACTOR_COUNT];
    // (proposal id, actor index) for every vote the contract accepted.
    let mut voted: BTreeSet<(u64, usize)> = BTreeSet::new();

    for op in ops.into_iter().take(MAX_OPS) {
        let now = env.ledger().timestamp();
        let proposal_count = client.get_proposal_count();

        match op {
            Op::Mint { actor, amount } => {
                let who = &actors[actor as usize % ACTOR_COUNT];
                client.mint_shares(&admin, who, &(amount.max(1) as u64));
            }
            Op::Transfer { from, to, amount } => {
                let f = actor_index(from);
                let t = actor_index(to);
                let amount = amount as u64;
                let result = client.try_transfer_shares(&actors[f], &actors[t], &amount);

                if amount == 0 {
                    assert!(result.is_err(), "zero-amount transfer was accepted");
                } else if now < locked_until[f] {
                    assert!(
                        result.is_err(),
                        "shares locked by a vote were transferred before voting ended"
                    );
                }
                if result.is_ok() {
                    assert!(
                        now >= locked_until[f],
                        "transfer succeeded while the sender's shares were locked"
                    );
                }
            }
            Op::Propose { actor, value } => {
                let proposer = &actors[actor_index(actor)];
                let _ = client.try_create_proposal(
                    proposer,
                    &String::from_str(&env, "fuzz proposal"),
                    &ProposalKind::Parameter(symbol_short!("FEE_BPS"), value as u64 % 1_001),
                );
            }
            Op::Vote {
                actor,
                proposal,
                support,
            } => {
                if proposal_count == 0 {
                    continue;
                }
                let id = 1 + proposal as u64 % proposal_count;
                let a = actor_index(actor);
                let result = client.try_vote(&actors[a], &id, &support);
                if result.is_ok() {
                    let proposal_state = client.get_proposal(&id);
                    assert!(
                        now < proposal_state.voting_ends_at,
                        "vote accepted after the voting period ended"
                    );
                    assert!(
                        voted.insert((id, a)),
                        "one account's vote was counted twice on the same proposal"
                    );
                    locked_until[a] = locked_until[a].max(proposal_state.voting_ends_at);
                }
            }
            Op::Advance { secs } => {
                env.ledger()
                    .with_mut(|l| l.timestamp = now + secs as u64);
            }
            Op::Finalize { proposal } => {
                if proposal_count == 0 {
                    continue;
                }
                let id = 1 + proposal as u64 % proposal_count;
                let result = client.try_finalize_proposal(&id);
                if let Ok(Ok(status)) = result {
                    assert!(
                        now >= client.get_proposal(&id).voting_ends_at,
                        "proposal finalized before its voting period ended"
                    );
                    assert_ne!(status, ProposalStatus::Active, "finalize left the proposal active");
                }
            }
        }
    }

    // Final check: every proposal's vote records agree with the model and tallies.
    let proposal_count = client.get_proposal_count();
    for id in 1..=proposal_count {
        let records = client.get_votes(&id);
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut for_weight: u64 = 0;
        let mut against_weight: u64 = 0;
        for record in records.iter() {
            let idx = actors
                .iter()
                .position(|a| *a == record.voter)
                .expect("vote recorded for an unknown voter");
            assert!(
                seen.insert(idx),
                "one account's weight appears more than once in the vote records"
            );
            if record.support {
                for_weight += record.weight;
            } else {
                against_weight += record.weight;
            }
        }
        let model_voters: BTreeSet<usize> = voted
            .iter()
            .filter(|(p, _)| *p == id)
            .map(|(_, a)| *a)
            .collect();
        assert_eq!(
            seen, model_voters,
            "recorded voters differ from the votes the model saw succeed"
        );

        let proposal = client.get_proposal(&id);
        assert_eq!(proposal.votes_for, for_weight, "votes_for does not match vote records");
        assert_eq!(
            proposal.votes_against, against_weight,
            "votes_against does not match vote records"
        );
    }
});

/// Maps an arbitrary byte onto a fixed actor slot.
fn actor_index(raw: u8) -> usize {
    raw as usize % ACTOR_COUNT
}
