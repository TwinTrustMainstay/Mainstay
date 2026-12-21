#![no_std]

//! Decentralized governance for platform parameters (issue #1740).
//!
//! * **Voting shares**: the admin bootstraps holders with shares. Holders can
//!   transfer them. Voting weight equals the voter's share balance.
//! * **Proposals**: any holder with at least `min_proposal_shares` can propose a
//!   parameter change or a treasury funding grant. The minimum is measured on the
//!   holder's balance at the start of the current ledger, so shares borrowed and
//!   returned within one ledger do not qualify (issue #2113).
//! * **Voting**: one vote per holder per proposal. Vote weight is the holder's
//!   balance *at proposal creation*, the same point the quorum base is taken, so
//!   shares received after a proposal is created carry no weight on it (issue
//!   #1945). A holder's balance is locked until that proposal's voting period
//!   ends, so shares cannot be voted, moved, and voted again.
//! * **Outcome**: a proposal passes when turnout meets `quorum_bps` of the share
//!   supply at creation and `approval_threshold_bps` of votes cast are in favour.
//! * **Execution**: a passed proposal can be executed once, and only after
//!   `execution_delay_secs` has elapsed since it was finalized. Parameter changes are
//!   written to the on-chain parameter store. Funding grants are debited from the
//!   treasury budget ledger and emit a `GOV_FUND` event carrying the recipient and
//!   amount.
//!
//! * **Treasury**: the treasury counter is backed by a Stellar token set once by
//!   the admin through `set_token`. `fund_treasury` transfers tokens from the admin
//!   into the contract and credits the counter. Executing a funding grant transfers
//!   tokens from the contract to the recipient and debits the counter. The counter
//!   therefore equals the contract's balance of that token, as long as no tokens
//!   are sent to the contract outside these paths (issue #2117). `set_token` can only
//!   run while the treasury is empty, so the counter never refers to two balances.
//!   A `GOV_FUND` event is emitted for both treasury credits and grants.
//! * **Emergency cancel**: a guardian multisig (M-of-N, set by the admin through
//!   `set_guardians`) can cancel a `Passed` proposal before it is executed, with a
//!   required reason. This covers a proposal that passed but is harmful (issue #2118).
//!   A `GOV_CNCL` event records the cancellation.

use shared::require_admin;
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, Env, String, Symbol, Vec,
};

/// Maximum votes recorded per proposal. Bounds history storage and the duplicate-vote scan.
pub const MAX_VOTES_PER_PROPOSAL: u32 = 500;
/// Maximum proposal title length in bytes.
pub const MAX_TITLE_LEN: u32 = 128;
/// Maximum proposals an address may have open for voting at once. A slot frees
/// when the proposal is finalized, either by `finalize_proposal` or by the
/// proposer's next `create_proposal` once the voting period has ended (issue #2112).
/// Bounds spam in persistent storage (issue #1952).
pub const MAX_ACTIVE_PROPOSALS_PER_ADDRESS: u32 = 5;
/// Maximum number of guardians in the emergency-cancel multisig.
pub const MAX_GUARDIANS: u32 = 10;
/// Maximum length of the reason given when cancelling a proposal, in bytes.
pub const MAX_CANCEL_REASON_LEN: u32 = 256;
const BPS: u64 = 10_000;
/// Smallest vote weight, in basis points of total shares at proposal creation, that may
/// vote. Holders below it cannot take one of the `MAX_VOTES_PER_PROPOSAL` slots (issue #2110).
pub const MIN_VOTE_WEIGHT_BPS: u64 = 1;
/// Length of a share-minting epoch, in seconds (one day).
pub const MINT_EPOCH_SECS: u64 = 86_400;
/// Share minting per epoch is capped at this many bps of the supply at the start of the epoch.
pub const MINT_EPOCH_CAP_BPS: u64 = 1_000;
/// Floor on the per-epoch mint cap, so an empty registry can still be bootstrapped.
pub const MINT_EPOCH_MIN_CAP: u64 = 1_000;

/// Schema of governable platform parameters: `(name, min, max)`, inclusive bounds.
/// Only these names can be set by a parameter proposal. All values are `u64`.
pub const GOVERNABLE_PARAMS: [(&str, u64, u64); 3] = [
    ("FEE_BPS", 0, 1_000),
    ("SLASH_BPS", 0, 5_000),
    ("HEARTBEAT", 60, 86_400),
];

/// Returns the inclusive `(min, max)` bounds for a governable parameter, or `None`
/// if the name is not in [`GOVERNABLE_PARAMS`].
pub fn param_bounds(env: &Env, name: &Symbol) -> Option<(u64, u64)> {
    GOVERNABLE_PARAMS.iter().find_map(|(key, min, max)| {
        if *name == Symbol::new(env, key) {
            Some((*min, *max))
        } else {
            None
        }
    })
}

/// Rejects parameter changes whose name is unknown or whose value is out of range.
fn validate_parameter(env: &Env, name: &Symbol, value: u64) {
    let (min, max) = param_bounds(env, name)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::UnknownParameter));
    if value < min || value > max {
        panic_with_error!(env, ContractError::ParameterOutOfRange);
    }
}

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    UnauthorizedAdmin = 3,
    /// Governance configuration is out of range.
    InvalidConfig = 4,
    /// Amount must be greater than zero.
    InvalidAmount = 5,
    /// Holder lacks the shares needed for the action.
    InsufficientShares = 6,
    /// Shares are locked by an active vote and cannot be transferred.
    SharesLocked = 7,
    ProposalNotFound = 8,
    /// Title, kind or parameter is invalid.
    InvalidProposal = 9,
    /// Voting is not open for this proposal.
    VotingClosed = 10,
    /// Holder has already voted on this proposal.
    AlreadyVoted = 11,
    /// The voting period has not ended.
    VotingStillOpen = 12,
    /// Proposal was already finalized.
    AlreadyFinalized = 13,
    /// Only passed proposals can be executed.
    ProposalNotPassed = 14,
    /// Proposal was already executed.
    AlreadyExecuted = 15,
    /// Treasury budget does not cover the funding grant.
    InsufficientBudget = 16,
    /// Proposal has reached `MAX_VOTES_PER_PROPOSAL`.
    TooManyVotes = 17,
    /// Parameter name is not in the governable schema.
    UnknownParameter = 19,
    /// Parameter value is outside the bounds defined in the schema.
    ParameterOutOfRange = 20,
    /// The execution delay after finalization has not elapsed.
    ExecutionDelayActive = 21,
    /// Proposer already has `MAX_ACTIVE_PROPOSALS_PER_ADDRESS` open proposals.
    ProposalLimitReached = 18,
    /// Minting would exceed the share-minting cap for the current epoch.
    MintCapExceeded = 22,
    /// The execution window after the delay has closed. The proposal can no longer be executed.
    ProposalExpired = 23,
    /// Vote weight is below `MIN_VOTE_WEIGHT_BPS` of total shares at proposal creation.
    VoteWeightTooLow = 24,
    /// Treasury token has not been set with `set_token`.
    TokenNotConfigured = 25,
    /// The treasury token can only change while the treasury holds no funds.
    TreasuryNotEmpty = 26,
    /// `set_guardians` has not been called, so no proposal can be cancelled.
    GuardiansNotConfigured = 27,
    /// The guardian set is empty, too large, contains duplicates, or the threshold is
    /// zero or above the number of guardians.
    InvalidGuardianSet = 28,
    /// A signer is not in the guardian set, or appears more than once.
    NotGuardian = 29,
    /// Fewer distinct guardians signed than the required threshold.
    GuardianThresholdNotMet = 30,
    /// The cancellation reason is empty or longer than `MAX_CANCEL_REASON_LEN`.
    ReasonRequired = 31,
    /// The proposal was already cancelled.
    ProposalCancelled = 32,
}

/// Rejects governance settings that are out of range. Shared by `initialize`,
/// proposal creation and execution of a `ProposalKind::Config` proposal.
fn validate_config(env: &Env, config: &GovernanceConfig) {
    if config.voting_period_secs == 0
        || config.quorum_bps == 0
        || config.quorum_bps as u64 > BPS
        || config.approval_threshold_bps == 0
        || config.approval_threshold_bps as u64 > BPS
        || config.execution_window_secs == 0
    {
        panic_with_error!(env, ContractError::InvalidConfig);
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GovernanceConfig {
    /// Seconds a proposal stays open for voting.
    pub voting_period_secs: u64,
    /// Minimum turnout as a share of total supply at creation (bps). 1..=10_000.
    pub quorum_bps: u32,
    /// Minimum share of votes cast in favour (bps). 1..=10_000.
    pub approval_threshold_bps: u32,
    /// Minimum shares a holder must own to create a proposal.
    pub min_proposal_shares: u64,
    /// Seconds between a proposal being finalized as `Passed` and when it may be
    /// executed. `0` disables the delay. Gives holders a window to react.
    pub execution_delay_secs: u64,
    /// Seconds, counted from the end of the execution delay, during which a passed
    /// proposal can still be executed. After that it expires and fails with
    /// `ProposalExpired`. Must be non-zero (1..).
    pub execution_window_secs: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalKind {
    /// Set a platform parameter to a new value.
    Parameter(Symbol, u64),
    /// Replace the governance configuration (voting period, quorum, approval
    /// threshold, proposal minimum, execution delay). Passed by vote like any other proposal.
    Config(GovernanceConfig),
    /// Grant `amount` from the treasury to `recipient`. On execution the treasury
    /// counter is debited, the treasury token is transferred to `recipient`, and a
    /// `GOV_FUND` event is emitted.
    Funding(Address, u64),
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProposalStatus {
    /// Voting is open, or the period has ended but the outcome is not yet finalized.
    Active = 0,
    Passed = 1,
    Rejected = 2,
    /// Turnout did not reach quorum.
    NoQuorum = 3,
    Executed = 4,
    /// A passed proposal was cancelled by the guardians before execution.
    Cancelled = 5,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal {
    pub id: u64,
    pub proposer: Address,
    pub title: String,
    pub kind: ProposalKind,
    pub created_at: u64,
    pub voting_ends_at: u64,
    /// Total share supply when the proposal was created. Quorum is measured against this.
    pub total_shares_snapshot: u64,
    /// Share-change sequence number at creation. Vote weight is each voter's
    /// balance as of this point.
    pub snapshot_seq: u64,
    pub votes_for: u64,
    pub votes_against: u64,
    pub status: ProposalStatus,
    /// Timestamp at which the proposal was executed. `0` if not yet executed.
    pub executed_at: u64,
    /// Timestamp at which the outcome was recorded by `finalize_proposal`. `0` until finalized.
    pub finalized_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VoteRecord {
    pub voter: Address,
    pub support: bool,
    pub weight: u64,
    pub cast_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
enum DataKey {
    Admin,
    Config,
    TotalShares,
    Shares(Address),
    /// Global counter incremented on every share balance change.
    ShareSeq,
    /// Sequence number of the most recent share change for a holder.
    LastChange(Address),
    /// `(change_seq, balance_before_change)` entries for a holder, ascending.
    /// Only kept when a proposal was created between the previous change and
    /// this one, since only those entries can answer a snapshot lookup.
    Checkpoints(Address),
    /// Snapshot sequence of the most recently created proposal, if any.
    LatestSnapshot,
    /// Ledger timestamp until which the holder's shares are locked by a vote.
    LockedUntil(Address),
    /// `(ledger_sequence, balance)`: the holder's balance before its first share
    /// change in that ledger. Used for proposer eligibility (issue #2113).
    LedgerStartBalance(Address),
    Treasury,
    /// Token contract that backs the treasury counter.
    Token,
    /// Emergency-cancel guardians `(members, threshold)`.
    Guardians,
    /// `(epoch, minted_in_epoch, cap)` for admin share minting (issue #2114).
    MintEpoch,
    NextProposalId,
    Proposal(u64),
    /// Ids of the holder's proposals that have not yet been finalized.
    ActiveProposals(Address),
    Votes(u64),
    Voted(u64, Address),
    Param(Symbol),
}

const PROPOSAL_TOPIC: Symbol = symbol_short!("GOV_PROP");
const VOTE_TOPIC: Symbol = symbol_short!("GOV_VOTE");
const FINALIZE_TOPIC: Symbol = symbol_short!("GOV_FIN");
const EXECUTE_TOPIC: Symbol = symbol_short!("GOV_EXEC");
const MINT_TOPIC: Symbol = symbol_short!("GOV_MINT");
const TRANSFER_TOPIC: Symbol = symbol_short!("GOV_XFER");
const FUND_TOPIC: Symbol = symbol_short!("GOV_FUND");
const CONFIG_TOPIC: Symbol = symbol_short!("GOV_CFG");
const PARAM_TOPIC: Symbol = symbol_short!("GOV_PARM");
const CANCEL_TOPIC: Symbol = symbol_short!("GOV_CNCL");

/// Emits a `GOV_CFG` event for every write to the governance configuration.
///
/// Data is `(proposal_id, before, after)`. `proposal_id` is `None` and `before` is
/// `None` for the write made by `initialize`.
fn emit_config_change(
    env: &Env,
    proposal_id: Option<u64>,
    before: Option<GovernanceConfig>,
    after: &GovernanceConfig,
) {
    env.events()
        .publish((CONFIG_TOPIC,), (proposal_id, before, after.clone()));
}

/// Emits a `GOV_PARM` event for every write to the parameter store.
///
/// Topics are `(GOV_PARM, name)`. Data is `(proposal_id, before, after)`, where
/// `before` is `None` if the parameter had never been set.
fn emit_param_change(env: &Env, proposal_id: u64, name: &Symbol, before: Option<u64>, after: u64) {
    env.events()
        .publish((PARAM_TOPIC, name.clone()), (proposal_id, before, after));
}

fn require_admin_auth(env: &Env, admin: &Address) {
    let stored: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized));
    if require_admin(admin, &stored).is_err() {
        panic_with_error!(env, ContractError::UnauthorizedAdmin);
    }
}

/// Extends instance storage (config, totals, treasury) on every state change, so an
/// unrefreshed TTL cannot archive governance state (issue #2111).
fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(shared::TTL_THRESHOLD, shared::TTL_TARGET);
}

fn load_config(env: &Env) -> GovernanceConfig {
    env.storage()
        .instance()
        .get(&DataKey::Config)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized))
}

/// The treasury token. Panics if `set_token` has not been called.
fn load_token(env: &Env) -> token::Client<'_> {
    let address: Address = env
        .storage()
        .instance()
        .get(&DataKey::Token)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::TokenNotConfigured));
    token::Client::new(env, &address)
}

/// The treasury budget counter.
fn treasury_balance(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::Treasury)
        .unwrap_or(0)
}

fn balance_of(env: &Env, holder: &Address) -> u64 {
    env.storage()
        .persistent()
        .get(&DataKey::Shares(holder.clone()))
        .unwrap_or(0)
}

/// Mint allowance for an epoch that starts with `supply` shares in circulation.
fn mint_cap_for_supply(supply: u64) -> u64 {
    let proportional = (supply as u128 * MINT_EPOCH_CAP_BPS as u128 / BPS as u128) as u64;
    proportional.max(MINT_EPOCH_MIN_CAP)
}

/// Advances the share-change sequence and returns the new value.
fn next_share_seq(env: &Env) -> u64 {
    let seq = env
        .storage()
        .instance()
        .get(&DataKey::ShareSeq)
        .unwrap_or(0u64)
        + 1;
    env.storage().instance().set(&DataKey::ShareSeq, &seq);
    seq
}

/// Records the balance a holder had before a change at `seq`, when a proposal
/// created since the holder's previous change needs it for a snapshot lookup.
fn record_checkpoint(env: &Env, holder: &Address, balance_before: u64, seq: u64) {
    let last_change: u64 = env
        .storage()
        .persistent()
        .get(&DataKey::LastChange(holder.clone()))
        .unwrap_or(0);
    let latest_snapshot: Option<u64> = env.storage().instance().get(&DataKey::LatestSnapshot);
    if let Some(snapshot) = latest_snapshot {
        if snapshot >= last_change {
            let key = DataKey::Checkpoints(holder.clone());
            let mut checkpoints: Vec<(u64, u64)> = env
                .storage()
                .persistent()
                .get(&key)
                .unwrap_or_else(|| Vec::new(env));
            checkpoints.push_back((seq, balance_before));
            env.storage().persistent().set(&key, &checkpoints);
            env.storage()
                .persistent()
                .extend_ttl(&key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
        }
    }
    let change_key = DataKey::LastChange(holder.clone());
    env.storage().persistent().set(&change_key, &seq);
    env.storage()
        .persistent()
        .extend_ttl(&change_key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
}

/// A holder's share balance as it stood at `snapshot_seq`.
fn balance_at(env: &Env, holder: &Address, snapshot_seq: u64) -> u64 {
    let last_change: u64 = env
        .storage()
        .persistent()
        .get(&DataKey::LastChange(holder.clone()))
        .unwrap_or(0);
    if last_change <= snapshot_seq {
        return balance_of(env, holder);
    }
    // The first change after the snapshot recorded the balance it replaced.
    let checkpoints: Vec<(u64, u64)> = env
        .storage()
        .persistent()
        .get(&DataKey::Checkpoints(holder.clone()))
        .unwrap_or_else(|| Vec::new(env));
    for (seq, balance_before) in checkpoints.iter() {
        if seq > snapshot_seq {
            return balance_before;
        }
    }
    0
}

/// The holder's balance at the start of the current ledger. A share change made
/// earlier in the same ledger does not alter this value, so shares borrowed and
/// returned within one ledger never count toward proposer eligibility.
fn ledger_start_balance(env: &Env, holder: &Address) -> u64 {
    let current = env.ledger().sequence();
    match env
        .storage()
        .persistent()
        .get::<_, (u32, u64)>(&DataKey::LedgerStartBalance(holder.clone()))
    {
        Some((ledger, balance)) if ledger == current => balance,
        _ => balance_of(env, holder),
    }
}

fn set_balance(env: &Env, holder: &Address, amount: u64) {
    let current = env.ledger().sequence();
    let start_key = DataKey::LedgerStartBalance(holder.clone());
    let recorded_ledger = env
        .storage()
        .persistent()
        .get::<_, (u32, u64)>(&start_key)
        .map(|(ledger, _)| ledger);
    if recorded_ledger != Some(current) {
        env.storage()
            .persistent()
            .set(&start_key, &(current, balance_of(env, holder)));
        env.storage()
            .persistent()
            .extend_ttl(&start_key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
    }
    let seq = next_share_seq(env);
    record_checkpoint(env, holder, balance_of(env, holder), seq);
    let key = DataKey::Shares(holder.clone());
    if amount == 0 {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, &amount);
        env.storage()
            .persistent()
            .extend_ttl(&key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
    }
}

/// Ids of a proposer's proposals that have not yet been finalized.
fn load_open_proposals(env: &Env, proposer: &Address) -> Vec<u64> {
    env.storage()
        .persistent()
        .get(&DataKey::ActiveProposals(proposer.clone()))
        .unwrap_or_else(|| Vec::new(env))
}

fn store_open_proposals(env: &Env, proposer: &Address, open: &Vec<u64>) {
    let key = DataKey::ActiveProposals(proposer.clone());
    if open.is_empty() {
        env.storage().persistent().remove(&key);
    } else {
        env.storage().persistent().set(&key, open);
        env.storage()
            .persistent()
            .extend_ttl(&key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
    }
}

/// Records the outcome of a proposal whose voting period has ended and emits the
/// finalize event. The caller updates the proposer's open-proposal list.
fn finalize_outcome(env: &Env, proposal: &mut Proposal, config: &GovernanceConfig) -> ProposalStatus {
    proposal.status = outcome(
        proposal.votes_for,
        proposal.votes_against,
        proposal.total_shares_snapshot,
        config.quorum_bps,
        config.approval_threshold_bps,
    );
    proposal.finalized_at = env.ledger().timestamp();
    store_proposal(env, proposal);
    env.events()
        .publish((FINALIZE_TOPIC, proposal.id), (proposal.status,));
    proposal.status
}

fn total_shares(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::TotalShares)
        .unwrap_or(0)
}

fn load_proposal(env: &Env, id: u64) -> Proposal {
    env.storage()
        .persistent()
        .get(&DataKey::Proposal(id))
        .unwrap_or_else(|| panic_with_error!(env, ContractError::ProposalNotFound))
}

fn store_proposal(env: &Env, proposal: &Proposal) {
    let key = DataKey::Proposal(proposal.id);
    env.storage().persistent().set(&key, proposal);
    env.storage()
        .persistent()
        .extend_ttl(&key, shared::TTL_THRESHOLD, shared::TTL_TARGET);
}

/// Pure outcome rule, separated for unit testing.
///
/// Returns `NoQuorum` when `votes_cast` is below `quorum_bps` of `total_snapshot`,
/// `Passed` when the for-share meets the approval threshold, otherwise `Rejected`.
pub fn outcome(
    votes_for: u64,
    votes_against: u64,
    total_snapshot: u64,
    quorum_bps: u32,
    approval_threshold_bps: u32,
) -> ProposalStatus {
    let votes_cast = votes_for.saturating_add(votes_against);
    let quorum_met = (votes_cast as u128) * (BPS as u128)
        >= (total_snapshot as u128) * (quorum_bps as u128)
        && votes_cast > 0;
    if !quorum_met {
        return ProposalStatus::NoQuorum;
    }
    let approved = (votes_for as u128) * (BPS as u128)
        >= (votes_cast as u128) * (approval_threshold_bps as u128);
    if approved {
        ProposalStatus::Passed
    } else {
        ProposalStatus::Rejected
    }
}

#[contract]
pub struct Governance;

#[contractimpl]
impl Governance {
    /// One-time setup.
    ///
    /// # Panics
    /// - [`ContractError::AlreadyInitialized`] if called twice
    /// - [`ContractError::InvalidConfig`] if any setting is out of range
    pub fn initialize(env: Env, admin: Address, config: GovernanceConfig) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        validate_config(&env, &config);
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Config, &config);
        emit_config_change(&env, None, None, &config);
        env.storage().instance().set(&DataKey::TotalShares, &0u64);
        env.storage().instance().set(&DataKey::Treasury, &0u64);
        env.storage()
            .instance()
            .set(&DataKey::NextProposalId, &1u64);
        env.storage()
            .instance()
            .extend_ttl(shared::TTL_THRESHOLD, shared::TTL_TARGET);
    }

    /// Admin-only: issue voting shares to a holder (bootstrapping or grants).
    ///
    /// Minting is capped per epoch of [`MINT_EPOCH_SECS`]. The cap is
    /// [`MINT_EPOCH_CAP_BPS`] of the supply when the epoch's first mint happens,
    /// and at least [`MINT_EPOCH_MIN_CAP`]. The `GOV_MINT` event carries
    /// `(admin, amount, new_total)`.
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` is not the stored admin
    /// - [`ContractError::InvalidAmount`] if `amount` is zero
    /// - [`ContractError::MintCapExceeded`] if the epoch's remaining mint allowance is below `amount`
    pub fn mint_shares(env: Env, admin: Address, holder: Address, amount: u64) {
        require_admin_auth(&env, &admin);
        bump_instance(&env);
        if amount == 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let supply = total_shares(&env);
        let epoch = env.ledger().timestamp() / MINT_EPOCH_SECS;
        let (minted_so_far, cap) = match env
            .storage()
            .instance()
            .get::<_, (u64, u64, u64)>(&DataKey::MintEpoch)
        {
            Some((stored_epoch, minted, cap)) if stored_epoch == epoch => (minted, cap),
            _ => (0, mint_cap_for_supply(supply)),
        };
        let minted = minted_so_far
            .checked_add(amount)
            .filter(|total| *total <= cap)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::MintCapExceeded));
        env.storage()
            .instance()
            .set(&DataKey::MintEpoch, &(epoch, minted, cap));

        set_balance(&env, &holder, balance_of(&env, &holder) + amount);
        let new_total = supply + amount;
        env.storage()
            .instance()
            .set(&DataKey::TotalShares, &new_total);
        env.events()
            .publish((MINT_TOPIC, holder), (admin, amount, new_total));
    }

    /// Transfer voting shares. Shares locked by an active vote cannot be transferred.
    ///
    /// # Panics
    /// - [`ContractError::InvalidAmount`] if `amount` is zero
    /// - [`ContractError::SharesLocked`] if the sender's shares are locked by a vote
    /// - [`ContractError::InsufficientShares`] if the sender holds fewer than `amount`
    pub fn transfer_shares(env: Env, from: Address, to: Address, amount: u64) {
        from.require_auth();
        bump_instance(&env);
        if amount == 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let now = env.ledger().timestamp();
        let locked_until: u64 = env
            .storage()
            .persistent()
            .get(&DataKey::LockedUntil(from.clone()))
            .unwrap_or(0);
        if now < locked_until {
            panic_with_error!(&env, ContractError::SharesLocked);
        }
        let from_balance = balance_of(&env, &from);
        if from_balance < amount {
            panic_with_error!(&env, ContractError::InsufficientShares);
        }
        set_balance(&env, &from, from_balance - amount);
        set_balance(&env, &to, balance_of(&env, &to) + amount);
        env.events().publish((TRANSFER_TOPIC,), (from, to, amount));
    }

    /// Create a proposal. The proposer must hold at least `min_proposal_shares`.
    ///
    /// # Returns
    /// The new proposal id.
    ///
    /// # Panics
    /// - [`ContractError::InsufficientShares`] if the proposer is below the minimum (or holds none).
    ///   The minimum is checked against the proposer's balance at the start of the current ledger.
    /// - [`ContractError::InvalidProposal`] if the title is empty or longer than [`MAX_TITLE_LEN`],
    ///   or a funding amount is zero
    /// - [`ContractError::InvalidConfig`] if a `Config` proposal carries an out-of-range setting
    /// - [`ContractError::UnknownParameter`] if a parameter name is not in [`GOVERNABLE_PARAMS`]
    /// - [`ContractError::ParameterOutOfRange`] if a parameter value is outside its bounds
    /// - [`ContractError::ProposalLimitReached`] if the proposer already has
    ///   [`MAX_ACTIVE_PROPOSALS_PER_ADDRESS`] unfinalized proposals
    pub fn create_proposal(env: Env, proposer: Address, title: String, kind: ProposalKind) -> u64 {
        proposer.require_auth();
        bump_instance(&env);
        let config = load_config(&env);
        // Eligibility uses the balance at the start of this ledger, not the live
        // balance, so shares borrowed and returned in the same ledger do not count (#2113).
        let power = ledger_start_balance(&env, &proposer);
        if power == 0 || power < config.min_proposal_shares {
            panic_with_error!(&env, ContractError::InsufficientShares);
        }
        if title.is_empty() || title.len() > MAX_TITLE_LEN {
            panic_with_error!(&env, ContractError::InvalidProposal);
        }
        match &kind {
            ProposalKind::Config(new_config) => validate_config(&env, new_config),
            ProposalKind::Funding(_, 0) => {
                panic_with_error!(&env, ContractError::InvalidProposal);
            }
            ProposalKind::Parameter(name, value) => validate_parameter(&env, name, *value),
            _ => {}
        }
        // Finalize the proposer's proposals whose voting period has ended, so their
        // slots are freed before the cap is checked (issue #2112).
        let now = env.ledger().timestamp();
        let mut still_open: Vec<u64> = Vec::new(&env);
        for open_id in load_open_proposals(&env, &proposer).iter() {
            let mut open_proposal = load_proposal(&env, open_id);
            if now >= open_proposal.voting_ends_at {
                finalize_outcome(&env, &mut open_proposal, &config);
            } else {
                still_open.push_back(open_id);
            }
        }
        if still_open.len() >= MAX_ACTIVE_PROPOSALS_PER_ADDRESS {
            panic_with_error!(&env, ContractError::ProposalLimitReached);
        }

        let id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextProposalId)
            .unwrap_or(1);
        env.storage()
            .instance()
            .set(&DataKey::NextProposalId, &(id + 1));

        still_open.push_back(id);
        store_open_proposals(&env, &proposer, &still_open);
        let snapshot_seq: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ShareSeq)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&DataKey::LatestSnapshot, &Some(snapshot_seq));
        let proposal = Proposal {
            id,
            proposer: proposer.clone(),
            title,
            kind,
            created_at: now,
            voting_ends_at: now + config.voting_period_secs,
            total_shares_snapshot: total_shares(&env),
            snapshot_seq,
            votes_for: 0,
            votes_against: 0,
            status: ProposalStatus::Active,
            executed_at: 0,
            finalized_at: 0,
        };
        store_proposal(&env, &proposal);
        env.events()
            .publish((PROPOSAL_TOPIC, id), (proposer, proposal.voting_ends_at));
        id
    }

    /// Cast a vote. Weight is the voter's share balance at proposal creation, so
    /// shares received after creation add no weight. The live balance is locked
    /// until the voting period ends.
    ///
    /// # Panics
    /// - [`ContractError::ProposalNotFound`] if the proposal does not exist
    /// - [`ContractError::VotingClosed`] if the proposal is not active or the period has ended
    /// - [`ContractError::InsufficientShares`] if the voter held no shares at proposal creation
    /// - [`ContractError::AlreadyVoted`] if the voter already voted on this proposal
    /// - [`ContractError::VoteWeightTooLow`] if the weight is below [`MIN_VOTE_WEIGHT_BPS`]
    ///   of total shares at creation. Such votes cannot take a slot under the vote cap.
    /// - [`ContractError::TooManyVotes`] if the proposal has reached its vote cap
    pub fn vote(env: Env, voter: Address, proposal_id: u64, support: bool) {
        voter.require_auth();
        bump_instance(&env);
        let mut proposal = load_proposal(&env, proposal_id);
        let now = env.ledger().timestamp();
        if proposal.status != ProposalStatus::Active || now >= proposal.voting_ends_at {
            panic_with_error!(&env, ContractError::VotingClosed);
        }
        let weight = balance_at(&env, &voter, proposal.snapshot_seq);
        if weight == 0 {
            panic_with_error!(&env, ContractError::InsufficientShares);
        }
        if (weight as u128) * (BPS as u128)
            < (proposal.total_shares_snapshot as u128) * (MIN_VOTE_WEIGHT_BPS as u128)
        {
            panic_with_error!(&env, ContractError::VoteWeightTooLow);
        }
        let voted_key = DataKey::Voted(proposal_id, voter.clone());
        if env.storage().persistent().has(&voted_key) {
            panic_with_error!(&env, ContractError::AlreadyVoted);
        }
        let votes_key = DataKey::Votes(proposal_id);
        let mut votes: Vec<VoteRecord> = env
            .storage()
            .persistent()
            .get(&votes_key)
            .unwrap_or_else(|| Vec::new(&env));
        if votes.len() >= MAX_VOTES_PER_PROPOSAL {
            panic_with_error!(&env, ContractError::TooManyVotes);
        }

        votes.push_back(VoteRecord {
            voter: voter.clone(),
            support,
            weight,
            cast_at: now,
        });
        env.storage().persistent().set(&votes_key, &votes);
        env.storage().persistent().extend_ttl(
            &votes_key,
            shared::TTL_THRESHOLD,
            shared::TTL_TARGET,
        );
        env.storage().persistent().set(&voted_key, &true);
        env.storage().persistent().extend_ttl(
            &voted_key,
            shared::TTL_THRESHOLD,
            shared::TTL_TARGET,
        );

        // Lock the voter's balance until voting ends so the same shares cannot be
        // moved and voted again on this proposal.
        let lock_key = DataKey::LockedUntil(voter.clone());
        let existing: u64 = env.storage().persistent().get(&lock_key).unwrap_or(0);
        let lock_until = existing.max(proposal.voting_ends_at);
        env.storage().persistent().set(&lock_key, &lock_until);
        env.storage()
            .persistent()
            .extend_ttl(&lock_key, shared::TTL_THRESHOLD, shared::TTL_TARGET);

        if support {
            proposal.votes_for += weight;
        } else {
            proposal.votes_against += weight;
        }
        store_proposal(&env, &proposal);
        env.events()
            .publish((VOTE_TOPIC, proposal_id), (voter, support, weight));
    }

    /// Close voting and record the outcome. Callable by anyone after the voting period ends.
    ///
    /// # Panics
    /// - [`ContractError::ProposalNotFound`] if the proposal does not exist
    /// - [`ContractError::AlreadyFinalized`] if the outcome is already recorded
    /// - [`ContractError::VotingStillOpen`] if the voting period has not ended
    pub fn finalize_proposal(env: Env, proposal_id: u64) -> ProposalStatus {
        bump_instance(&env);
        let mut proposal = load_proposal(&env, proposal_id);
        if proposal.status != ProposalStatus::Active {
            panic_with_error!(&env, ContractError::AlreadyFinalized);
        }
        if env.ledger().timestamp() < proposal.voting_ends_at {
            panic_with_error!(&env, ContractError::VotingStillOpen);
        }
        let config = load_config(&env);
        let status = finalize_outcome(&env, &mut proposal, &config);
        let proposer = proposal.proposer.clone();
        let mut remaining: Vec<u64> = Vec::new(&env);
        for open_id in load_open_proposals(&env, &proposer).iter() {
            if open_id != proposal_id {
                remaining.push_back(open_id);
            }
        }
        store_open_proposals(&env, &proposer, &remaining);
        status
    }

    /// Apply a passed proposal. Callable by anyone, once.
    ///
    /// # Panics
    /// - [`ContractError::ProposalNotFound`] if the proposal does not exist
    /// - [`ContractError::AlreadyExecuted`] if already executed
    /// - [`ContractError::ProposalNotPassed`] if the proposal has not passed
    /// - [`ContractError::ProposalCancelled`] if the guardians cancelled the proposal
    /// - [`ContractError::ExecutionDelayActive`] if `execution_delay_secs` has not elapsed since finalization
    /// - [`ContractError::ProposalExpired`] if `execution_window_secs` has elapsed after the delay
    /// - [`ContractError::InsufficientBudget`] if a funding grant exceeds the treasury balance
    /// - [`ContractError::TokenNotConfigured`] if a funding grant is executed before `set_token`
    /// - [`ContractError::UnknownParameter`] / [`ContractError::ParameterOutOfRange`] if a
    ///   parameter change fails schema validation (re-checked at execution)
    ///
    /// For a funding grant this debits the treasury counter, transfers the treasury
    /// token to the recipient, and emits a `GOV_FUND` event with `(recipient, amount)`.
    pub fn execute_proposal(env: Env, proposal_id: u64) {
        bump_instance(&env);
        let mut proposal = load_proposal(&env, proposal_id);
        if proposal.status == ProposalStatus::Executed {
            panic_with_error!(&env, ContractError::AlreadyExecuted);
        }
        if proposal.status == ProposalStatus::Cancelled {
            panic_with_error!(&env, ContractError::ProposalCancelled);
        }
        if proposal.status != ProposalStatus::Passed {
            panic_with_error!(&env, ContractError::ProposalNotPassed);
        }
        let config = load_config(&env);
        let earliest = proposal
            .finalized_at
            .saturating_add(config.execution_delay_secs);
        let now = env.ledger().timestamp();
        if now < earliest {
            panic_with_error!(&env, ContractError::ExecutionDelayActive);
        }
        let expires_at = earliest.saturating_add(config.execution_window_secs);
        if now >= expires_at {
            panic_with_error!(&env, ContractError::ProposalExpired);
        }
        match proposal.kind.clone() {
            ProposalKind::Config(new_config) => {
                validate_config(&env, &new_config);
                let before = load_config(&env);
                env.storage().instance().set(&DataKey::Config, &new_config);
                emit_config_change(&env, Some(proposal_id), Some(before), &new_config);
            }
            ProposalKind::Parameter(name, value) => {
                validate_parameter(&env, &name, value);
                let before: Option<u64> = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Param(name.clone()));
                env.storage()
                    .persistent()
                    .set(&DataKey::Param(name.clone()), &value);
                emit_param_change(&env, proposal_id, &name, before, value);
            }
            ProposalKind::Funding(recipient, amount) => {
                let treasury = treasury_balance(&env);
                if amount > treasury {
                    panic_with_error!(&env, ContractError::InsufficientBudget);
                }
                load_token(&env).transfer(
                    &env.current_contract_address(),
                    &recipient,
                    &(amount as i128),
                );
                env.storage()
                    .instance()
                    .set(&DataKey::Treasury, &(treasury - amount));
                env.events()
                    .publish((FUND_TOPIC, proposal_id), (recipient, amount));
            }
        }
        let now = env.ledger().timestamp();
        proposal.status = ProposalStatus::Executed;
        proposal.executed_at = now;
        store_proposal(&env, &proposal);
        env.events().publish((EXECUTE_TOPIC, proposal_id), (now,));
    }

    /// Admin-only: set the token that backs the treasury. Only allowed while the
    /// treasury counter is zero, so the counter always matches one token balance.
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` is not the stored admin
    /// - [`ContractError::TreasuryNotEmpty`] if the treasury holds funds
    pub fn set_token(env: Env, admin: Address, token: Address) {
        require_admin_auth(&env, &admin);
        if treasury_balance(&env) != 0 {
            panic_with_error!(&env, ContractError::TreasuryNotEmpty);
        }
        env.storage().instance().set(&DataKey::Token, &token);
    }

    /// Admin-only: transfer `amount` of the treasury token from `admin` into the
    /// contract and credit the treasury counter. Funding grants draw from this balance.
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` is not the stored admin
    /// - [`ContractError::InvalidAmount`] if `amount` is zero
    /// - [`ContractError::TokenNotConfigured`] if `set_token` has not been called
    pub fn fund_treasury(env: Env, admin: Address, amount: u64) {
        require_admin_auth(&env, &admin);
        bump_instance(&env);
        if amount == 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        load_token(&env).transfer(&admin, &env.current_contract_address(), &(amount as i128));
        env.storage()
            .instance()
            .set(&DataKey::Treasury, &(treasury_balance(&env) + amount));
        env.events().publish((FUND_TOPIC,), (admin, amount));
    }

    /// Admin-only: set the guardian multisig that can cancel passed proposals.
    /// Replaces any previous set.
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` is not the stored admin
    /// - [`ContractError::InvalidGuardianSet`] if the set is empty or larger than
    ///   `MAX_GUARDIANS`, has duplicates, or `threshold` is zero or above the set size
    pub fn set_guardians(env: Env, admin: Address, guardians: Vec<Address>, threshold: u32) {
        require_admin_auth(&env, &admin);
        let len = guardians.len();
        if len == 0 || len > MAX_GUARDIANS || threshold == 0 || threshold > len {
            panic_with_error!(&env, ContractError::InvalidGuardianSet);
        }
        for (i, guardian) in guardians.iter().enumerate() {
            for later in guardians.iter().skip(i + 1) {
                if later == guardian {
                    panic_with_error!(&env, ContractError::InvalidGuardianSet);
                }
            }
        }
        env.storage()
            .instance()
            .set(&DataKey::Guardians, &(guardians, threshold));
    }

    /// Cancel a `Passed` proposal before it is executed. Requires `threshold` distinct
    /// guardians from the set configured by `set_guardians`, each authorizing the call,
    /// and a non-empty reason. Emits a `GOV_CNCL` event with `(signers, reason)`.
    ///
    /// # Panics
    /// - [`ContractError::ProposalNotFound`] if the proposal does not exist
    /// - [`ContractError::GuardiansNotConfigured`] if `set_guardians` has not been called
    /// - [`ContractError::ReasonRequired`] if the reason is empty or too long
    /// - [`ContractError::NotGuardian`] if a signer is not a guardian or signs twice
    /// - [`ContractError::GuardianThresholdNotMet`] if fewer than `threshold` guardians sign
    /// - [`ContractError::AlreadyExecuted`] if the proposal was already executed
    /// - [`ContractError::ProposalCancelled`] if the proposal was already cancelled
    /// - [`ContractError::ProposalNotPassed`] if the proposal is not in the `Passed` state
    pub fn cancel_passed_proposal(
        env: Env,
        proposal_id: u64,
        signers: Vec<Address>,
        reason: String,
    ) {
        let (guardians, threshold): (Vec<Address>, u32) = env
            .storage()
            .instance()
            .get(&DataKey::Guardians)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::GuardiansNotConfigured));
        if reason.is_empty() || reason.len() > MAX_CANCEL_REASON_LEN {
            panic_with_error!(&env, ContractError::ReasonRequired);
        }
        for (i, signer) in signers.iter().enumerate() {
            if !guardians.contains(&signer) {
                panic_with_error!(&env, ContractError::NotGuardian);
            }
            for later in signers.iter().skip(i + 1) {
                if later == signer {
                    panic_with_error!(&env, ContractError::NotGuardian);
                }
            }
        }
        if signers.len() < threshold {
            panic_with_error!(&env, ContractError::GuardianThresholdNotMet);
        }
        for signer in signers.iter() {
            signer.require_auth();
        }

        let mut proposal = load_proposal(&env, proposal_id);
        match proposal.status {
            ProposalStatus::Executed => panic_with_error!(&env, ContractError::AlreadyExecuted),
            ProposalStatus::Cancelled => panic_with_error!(&env, ContractError::ProposalCancelled),
            ProposalStatus::Passed => {}
            _ => panic_with_error!(&env, ContractError::ProposalNotPassed),
        }
        proposal.status = ProposalStatus::Cancelled;
        store_proposal(&env, &proposal);
        env.events()
            .publish((CANCEL_TOPIC, proposal_id), (signers, reason));
    }

    /// Get a proposal by id.
    ///
    /// # Panics
    /// - [`ContractError::ProposalNotFound`] if the proposal does not exist
    pub fn get_proposal(env: Env, proposal_id: u64) -> Proposal {
        load_proposal(&env, proposal_id)
    }

    /// Votes cast on a proposal, in cast order.
    pub fn get_votes(env: Env, proposal_id: u64) -> Vec<VoteRecord> {
        env.storage()
            .persistent()
            .get(&DataKey::Votes(proposal_id))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Number of proposals created so far.
    pub fn get_proposal_count(env: Env) -> u64 {
        let next: u64 = env
            .storage()
            .instance()
            .get(&DataKey::NextProposalId)
            .unwrap_or(1);
        next - 1
    }

    /// Voting shares held by `holder`.
    pub fn get_shares(env: Env, holder: Address) -> u64 {
        balance_of(&env, &holder)
    }

    /// Total voting shares in circulation.
    pub fn get_total_shares(env: Env) -> u64 {
        total_shares(&env)
    }

    /// Treasury budget remaining. Equals the contract's balance of the treasury token.
    pub fn get_treasury_balance(env: Env) -> u64 {
        treasury_balance(&env)
    }

    /// Value of a platform parameter set by an executed proposal.
    pub fn get_parameter(env: Env, name: Symbol) -> Option<u64> {
        env.storage().persistent().get(&DataKey::Param(name))
    }

    /// Current governance configuration.
    pub fn get_config(env: Env) -> GovernanceConfig {
        load_config(&env)
    }
}

#[cfg(test)]
mod test;
