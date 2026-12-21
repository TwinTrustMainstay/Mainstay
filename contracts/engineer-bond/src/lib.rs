#![no_std]

//! Engineer performance bonds (issue #1735).
//!
//! Engineers lock tokens (typically XLM through the native Stellar Asset Contract) as a
//! performance bond. The admin records job outcomes, opens disputes and slashes bonds
//! when work is poor. Slashed tokens go to a treasury address.
//!
//! Recovery rules:
//! - A poor outcome resets the engineer's good-job streak to zero.
//! - Once an engineer has been slashed, withdrawals are blocked until the streak reaches
//!   [`RECOVERY_STREAK`]. Good performance is what restores withdrawal rights. If the streak
//!   never recovers (for example, the admin key is lost), withdrawal is allowed once
//!   [`SLASH_EXIT_SECS`] has passed since the most recent slash.
//! - An open dispute blocks withdrawal and makes the engineer not bonded. A dispute lapses
//!   after [`DISPUTE_TIMEOUT_SECS`] so an unresolved dispute cannot lock the stake forever.
//! - Slashing is refused while a dispute is open. A slash may be linked to a resolved dispute.

#[cfg(test)]
mod test;

use shared::{extend_persistent_ttl, require_admin};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, token,
    Address, BytesN, Env, String, Vec,
};

/// Consecutive good-job outcomes an engineer must reach after a slash before withdrawing.
pub const RECOVERY_STREAK: u32 = 3;

/// Seconds an open dispute blocks withdrawal before it lapses (30 days).
pub const DISPUTE_TIMEOUT_SECS: u64 = 30 * 24 * 60 * 60;

/// Seconds after the most recent slash that a slashed engineer may withdraw without reaching
/// [`RECOVERY_STREAK`] (180 days).
///
/// Recovery normally depends on the admin recording good jobs. If the admin key is lost or
/// the admin is removed, that record can never be written, so without this exit a slashed
/// engineer's stake would be locked forever. Once this window has passed since the last
/// slash, the streak requirement no longer applies. See `docs/threat-model.md` (EB-01).
pub const SLASH_EXIT_SECS: u64 = 180 * 24 * 60 * 60;

/// Retention limit: maximum history entries kept per engineer.
///
/// When an engineer's history is full, the oldest entry is removed to make room for the
/// new one. Each removal emits a `bond_trnc` event carrying the dropped entry's kind, and
/// is counted in [`EngineerBond::get_history_dropped`], so the loss is never silent.
pub const MAX_HISTORY: u32 = 50;

/// Maximum length in bytes of a dispute reason.
pub const MAX_REASON_LEN: u32 = 256;

/// Schema version written into every [`BondEvent`]. Indexers read it to choose the decoder.
///
/// Bump it when the layout or meaning of a history entry changes. Old entries keep the version
/// they were written with, so decoders must handle every version they can still encounter.
pub const HISTORY_SCHEMA_VERSION: u32 = 1;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum ContractError {
    /// Contract has not been initialized.
    NotInitialized = 1,
    /// Contract has already been initialized.
    AlreadyInitialized = 2,
    /// Caller is not the admin.
    UnauthorizedAdmin = 3,
    /// Amount must be positive.
    InvalidAmount = 4,
    /// Slash or withdrawal exceeds the staked bond.
    InsufficientBond = 5,
    /// Remaining bond would fall below the minimum (withdraw all of it instead).
    BelowMinimumBond = 6,
    /// A dispute is open; withdrawal and slashing are blocked until it is resolved.
    DisputeOpen = 7,
    /// Engineer was slashed and has not yet recovered (good-job streak too short).
    RecoveryIncomplete = 8,
    /// A dispute is already open for this engineer.
    DisputeAlreadyOpen = 9,
    /// No dispute is open for this engineer.
    NoOpenDispute = 10,
    /// No dispute with the given identifier exists for this engineer.
    DisputeNotFound = 11,
    /// No bond record exists for this engineer; they never staked.
    BondNotFound = 12,
    /// Dispute reason must not be empty; an empty reason cannot be audited.
    EmptyReason = 13,
    /// Dispute reason exceeds [`MAX_REASON_LEN`] bytes.
    ReasonTooLong = 14,
    /// The requested outcome cannot be set by an admin (`Pending` or `TimedOut`).
    InvalidOutcome = 15,
    /// The slash would push the dispute's linked total above the amount it claims.
    ClaimExceeded = 16,
    /// The contract is paused; state-changing calls are blocked until it is unpaused.
    Paused = 17,
    /// No history entry exists at the given index.
    EntryNotFound = 18,
    /// The history entry at the given index is not a poor job, so it cannot be contested.
    NotAPoorJob = 19,
}

/// Outcome recorded when a dispute is resolved.
#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum DisputeOutcome {
    /// The dispute is still open and has no decision yet.
    Pending = 0,
    /// The complaint was valid; slashes may be linked to this dispute.
    Upheld = 1,
    /// The complaint was rejected; the engineer was cleared.
    Dismissed = 2,
    /// The dispute lapsed after [`DISPUTE_TIMEOUT_SECS`] without an admin decision. Set by the
    /// contract, never by [`EngineerBond::resolve_dispute`]. Distinct from `Dismissed`: a
    /// timeout is not a finding that the engineer was cleared.
    TimedOut = 3,
}

#[contracttype]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum EventKind {
    Posted = 0,
    Slashed = 1,
    Withdrawn = 2,
    GoodJob = 3,
    PoorJob = 4,
    DisputeOpened = 5,
    DisputeResolved = 6,
    DisputeTimedOut = 7,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bond {
    pub staked: i128,
    pub slashed_total: i128,
    pub good_streak: u32,
    pub dispute_open: bool,
    /// Ledger timestamp when the current dispute was opened; 0 when no dispute is open.
    pub dispute_opened_at: u64,
    /// Identifier of the most recently opened dispute; `0` if none has ever been opened.
    pub dispute_count: u32,
    /// Ledger timestamp of the most recent slash; `0` if the engineer was never slashed.
    pub last_slashed_at: u64,
}

/// A dispute against an engineer. `outcome` is `Pending` until it is resolved.
///
/// The reason, evidence hash and acting admin are kept as the audit record and are not
/// cleared when the dispute is resolved.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dispute {
    pub id: u32,
    pub outcome: DisputeOutcome,
    /// Total amount slashed and linked to this dispute.
    pub slashed_total: i128,
    /// Amount the dispute claims, fixed when it opens. Slashes linked to this dispute may not
    /// push `slashed_total` above it.
    pub claimed: i128,
    /// Admin address that opened the dispute.
    pub opened_by: Address,
    /// Human-readable reason for the dispute.
    pub reason: String,
    /// Hash of the off-chain evidence supporting the dispute.
    pub evidence_hash: BytesN<32>,
    /// Copy of the poor-job history entry this dispute contests. Holds one entry for an
    /// engineer dispute and none for an admin dispute. It is a copy, so the audit record
    /// survives later history truncation. (`Option` is not used here because the SDK does
    /// not support `Option` of a contract struct as a field.)
    pub contested_entry: Vec<BondEvent>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BondEvent {
    /// Layout version of this entry. See [`HISTORY_SCHEMA_VERSION`].
    pub schema_version: u32,
    pub kind: EventKind,
    pub amount: i128,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone)]
pub enum DataKey {
    Admin,
    Token,
    Treasury,
    MinBond,
    Bond(Address),
    /// Minimum a bond must keep when partially withdrawing. Fixed when the bond is opened
    /// from zero, so later changes to `MinBond` do not apply to it.
    BondFloor(Address),
    History(Address),
    Dispute(Address, u32),
    HistoryDropped(Address),
    Paused,
}

#[contract]
pub struct EngineerBond;

fn stored_admin(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized))
}

fn require_stored_admin(env: &Env, admin: &Address) {
    if require_admin(admin, &stored_admin(env)).is_err() {
        panic_with_error!(env, ContractError::UnauthorizedAdmin);
    }
}

fn is_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

/// Blocks a state-changing call while the contract is paused.
fn ensure_not_paused(env: &Env) {
    if is_paused(env) {
        panic_with_error!(env, ContractError::Paused);
    }
}

fn token_client(env: &Env) -> token::Client<'_> {
    let addr: Address = env
        .storage()
        .instance()
        .get(&DataKey::Token)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::NotInitialized));
    token::Client::new(env, &addr)
}

fn load_bond(env: &Env, engineer: &Address) -> Bond {
    env.storage()
        .persistent()
        .get(&DataKey::Bond(engineer.clone()))
        .unwrap_or(Bond {
            staked: 0,
            slashed_total: 0,
            good_streak: 0,
            dispute_open: false,
            dispute_opened_at: 0,
            dispute_count: 0,
            last_slashed_at: 0,
        })
}

/// Loads a bond that must already exist. Admin actions use this so they never create a
/// bond record for an engineer who never staked.
fn load_existing_bond(env: &Env, engineer: &Address) -> Bond {
    env.storage()
        .persistent()
        .get(&DataKey::Bond(engineer.clone()))
        .unwrap_or_else(|| panic_with_error!(env, ContractError::BondNotFound))
}

fn save_bond(env: &Env, engineer: &Address, bond: &Bond) {
    let key = DataKey::Bond(engineer.clone());
    env.storage().persistent().set(&key, bond);
    extend_persistent_ttl(env, key);
}

fn load_dispute(env: &Env, engineer: &Address, id: u32) -> Dispute {
    env.storage()
        .persistent()
        .get(&DataKey::Dispute(engineer.clone(), id))
        .unwrap_or_else(|| panic_with_error!(env, ContractError::DisputeNotFound))
}

fn save_dispute(env: &Env, engineer: &Address, dispute: &Dispute) {
    let key = DataKey::Dispute(engineer.clone(), dispute.id);
    env.storage().persistent().set(&key, dispute);
    extend_persistent_ttl(env, key);
}

fn validate_reason(env: &Env, reason: &String) {
    if reason.is_empty() {
        panic_with_error!(env, ContractError::EmptyReason);
    }
    if reason.len() > MAX_REASON_LEN {
        panic_with_error!(env, ContractError::ReasonTooLong);
    }
}

fn load_history(env: &Env, engineer: &Address) -> Vec<BondEvent> {
    env.storage()
        .persistent()
        .get(&DataKey::History(engineer.clone()))
        .unwrap_or_else(|| Vec::new(env))
}

/// Writes a new open dispute for an existing bond and returns its identifier. Callers are
/// responsible for authorization, pause checks and reason validation.
fn start_dispute(
    env: &Env,
    engineer: &Address,
    opened_by: Address,
    reason: String,
    evidence_hash: BytesN<32>,
    claimed: i128,
    contested_entry: Vec<BondEvent>,
) -> u32 {
    let mut bond = load_existing_bond(env, engineer);
    if bond.dispute_open {
        panic_with_error!(env, ContractError::DisputeAlreadyOpen);
    }
    bond.dispute_count += 1;
    bond.dispute_open = true;
    bond.dispute_opened_at = env.ledger().timestamp();
    save_bond(env, engineer, &bond);
    save_dispute(
        env,
        engineer,
        &Dispute {
            id: bond.dispute_count,
            outcome: DisputeOutcome::Pending,
            slashed_total: 0,
            claimed,
            opened_by,
            reason,
            evidence_hash,
            contested_entry,
        },
    );
    record(env, engineer, EventKind::DisputeOpened, 0);
    bond.dispute_count
}

fn record(env: &Env, engineer: &Address, kind: EventKind, amount: i128) {
    let key = DataKey::History(engineer.clone());
    let mut history: Vec<BondEvent> = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| Vec::new(env));
    if history.len() >= MAX_HISTORY {
        let dropped = history.get(0).unwrap();
        history.remove(0);

        let dropped_key = DataKey::HistoryDropped(engineer.clone());
        let total: u32 = env.storage().persistent().get(&dropped_key).unwrap_or(0);
        env.storage().persistent().set(&dropped_key, &(total + 1));
        extend_persistent_ttl(env, dropped_key);

        env.events().publish(
            (symbol_short!("bond_trnc"),),
            (engineer.clone(), dropped.kind),
        );
    }
    history.push_back(BondEvent {
        schema_version: HISTORY_SCHEMA_VERSION,
        kind,
        amount,
        timestamp: env.ledger().timestamp(),
    });
    env.storage().persistent().set(&key, &history);
    extend_persistent_ttl(env, key);
}

#[contractimpl]
impl EngineerBond {
    /// Sets the admin, bond token, treasury (slash destination) and minimum bond.
    pub fn initialize(env: Env, admin: Address, token: Address, treasury: Address, min_bond: i128) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error!(&env, ContractError::AlreadyInitialized);
        }
        if min_bond < 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Token, &token);
        env.storage().instance().set(&DataKey::Treasury, &treasury);
        env.storage().instance().set(&DataKey::MinBond, &min_bond);
    }

    /// Locks `amount` tokens from the engineer as a performance bond.
    pub fn post_bond(env: Env, engineer: Address, amount: i128) {
        ensure_not_paused(&env);
        engineer.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }

        token_client(&env).transfer(&engineer, &env.current_contract_address(), &amount);

        let mut bond = load_bond(&env, &engineer);
        if bond.staked == 0 {
            // Opening a bond (or reopening one fully withdrawn) adopts the minimum in force now.
            let key = DataKey::BondFloor(engineer.clone());
            env.storage().persistent().set(&key, &min_bond(&env));
            extend_persistent_ttl(&env, key);
        }
        bond.staked += amount;
        save_bond(&env, &engineer, &bond);
        record(&env, &engineer, EventKind::Posted, amount);

        env.events()
            .publish((symbol_short!("bond_post"),), (engineer, amount));
    }

    /// Sets the minimum bond for bonds opened from now on. Existing bonds keep the minimum
    /// they were opened under; see [`EngineerBond::bond_floor`].
    pub fn set_min_bond(env: Env, admin: Address, new_min: i128) {
        require_stored_admin(&env, &admin);
        if new_min < 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        env.storage().instance().set(&DataKey::MinBond, &new_min);
        env.events()
            .publish((symbol_short!("min_set"),), (admin, new_min));
    }

    /// The minimum an engineer's bond must keep when partially withdrawing.
    ///
    /// Bonds opened before the minimum last changed keep their original floor. A bond that
    /// predates floor tracking falls back to the current minimum.
    pub fn bond_floor(env: Env, engineer: Address) -> i128 {
        bond_floor_of(&env, &engineer)
    }

    /// Records the outcome of a job. A good job extends the streak, a poor one resets it.
    /// The engineer must already have a bond.
    pub fn record_performance(env: Env, admin: Address, engineer: Address, good: bool) {
        require_stored_admin(&env, &admin);
        ensure_not_paused(&env);
        let mut bond = load_existing_bond(&env, &engineer);
        if good {
            bond.good_streak = bond.good_streak.saturating_add(1);
            record(&env, &engineer, EventKind::GoodJob, 0);
        } else {
            bond.good_streak = 0;
            record(&env, &engineer, EventKind::PoorJob, 0);
        }
        save_bond(&env, &engineer, &bond);
    }

    /// Opens a dispute against the engineer and returns its identifier.
    ///
    /// Blocks withdrawal until it is resolved or lapses after [`DISPUTE_TIMEOUT_SECS`]. The
    /// reason, evidence hash, acting admin and `claimed_amount` are stored with the dispute and
    /// emitted. The reason must be non-empty and at most [`MAX_REASON_LEN`] bytes. The claimed
    /// amount must be positive; slashes linked to this dispute cannot exceed it. The engineer
    /// must already have a bond.
    pub fn open_dispute(
        env: Env,
        admin: Address,
        engineer: Address,
        reason: String,
        evidence_hash: BytesN<32>,
        claimed_amount: i128,
    ) -> u32 {
        require_stored_admin(&env, &admin);
        ensure_not_paused(&env);
        if claimed_amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        validate_reason(&env, &reason);
        let dispute_id = start_dispute(
            &env,
            &engineer,
            admin.clone(),
            reason.clone(),
            evidence_hash.clone(),
            claimed_amount,
            Vec::new(&env),
        );

        env.events().publish(
            (symbol_short!("disp_opn"),),
            (
                engineer,
                dispute_id,
                admin,
                reason,
                evidence_hash,
                claimed_amount,
            ),
        );
        dispute_id
    }

    /// Lets an engineer contest a poor job recorded against them. Opens a dispute that
    /// references the history entry at `entry_index` (as returned by `get_history` at the
    /// time of the call). The entry must be a `PoorJob`. A copy of it is stored with the
    /// dispute.
    ///
    /// The dispute uses the same flow as [`EngineerBond::open_dispute`]: it blocks withdrawal
    /// and slashing until the admin closes it with `resolve_dispute`. Only one dispute can be
    /// open at a time. The engineer must already have a bond. Emits `perf_cnt`.
    pub fn open_performance_dispute(
        env: Env,
        engineer: Address,
        entry_index: u32,
        reason: String,
        evidence_hash: BytesN<32>,
    ) -> u32 {
        engineer.require_auth();
        ensure_not_paused(&env);
        validate_reason(&env, &reason);
        let entry = load_history(&env, &engineer)
            .get(entry_index)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EntryNotFound));
        if entry.kind != EventKind::PoorJob {
            panic_with_error!(&env, ContractError::NotAPoorJob);
        }
        let dispute_id = start_dispute(
            &env,
            &engineer,
            engineer.clone(),
            reason.clone(),
            evidence_hash.clone(),
            0,
            Vec::from_array(&env, [entry]),
        );

        env.events().publish(
            (symbol_short!("perf_cnt"),),
            (engineer, dispute_id, entry_index, reason, evidence_hash),
        );
        dispute_id
    }

    /// Closes an open dispute and records its outcome.
    pub fn resolve_dispute(env: Env, admin: Address, engineer: Address, outcome: DisputeOutcome) {
        require_stored_admin(&env, &admin);
        ensure_not_paused(&env);
        if matches!(outcome, DisputeOutcome::Pending | DisputeOutcome::TimedOut) {
            panic_with_error!(&env, ContractError::InvalidOutcome);
        }
        let mut bond = load_bond(&env, &engineer);
        if !bond.dispute_open {
            panic_with_error!(&env, ContractError::NoOpenDispute);
        }
        let mut dispute = load_dispute(&env, &engineer, bond.dispute_count);
        dispute.outcome = outcome;
        save_dispute(&env, &engineer, &dispute);

        bond.dispute_open = false;
        bond.dispute_opened_at = 0;
        save_bond(&env, &engineer, &bond);
        record(&env, &engineer, EventKind::DisputeResolved, 0);

        env.events().publish(
            (symbol_short!("bond_disp"),),
            (engineer, dispute.id, outcome),
        );
    }

    /// Returns the dispute with identifier `id` for the engineer.
    pub fn get_dispute(env: Env, engineer: Address, id: u32) -> Dispute {
        load_dispute(&env, &engineer, id)
    }

    /// Slashes `amount` from the engineer's bond and transfers it to the treasury.
    /// A slash resets the good-job streak, so recovery must be earned again.
    ///
    /// Blocked while a dispute is open; the dispute must be resolved first. When `dispute_id`
    /// is given, the slash is linked to that dispute and added to its `slashed_total`. The
    /// dispute must exist for this engineer, and the linked total may not exceed the dispute's
    /// `claimed` amount (`ClaimExceeded`).
    pub fn slash(
        env: Env,
        admin: Address,
        engineer: Address,
        amount: i128,
        dispute_id: Option<u32>,
    ) {
        require_stored_admin(&env, &admin);
        ensure_not_paused(&env);
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let mut bond = load_bond(&env, &engineer);
        if bond.dispute_open {
            panic_with_error!(&env, ContractError::DisputeOpen);
        }
        if amount > bond.staked {
            panic_with_error!(&env, ContractError::InsufficientBond);
        }
        if let Some(id) = dispute_id {
            let mut dispute = load_dispute(&env, &engineer, id);
            if dispute.slashed_total + amount > dispute.claimed {
                panic_with_error!(&env, ContractError::ClaimExceeded);
            }
            dispute.slashed_total += amount;
            save_dispute(&env, &engineer, &dispute);
        }

        bond.staked -= amount;
        bond.slashed_total += amount;
        bond.good_streak = 0;
        bond.last_slashed_at = env.ledger().timestamp();
        save_bond(&env, &engineer, &bond);

        let treasury: Address = env
            .storage()
            .instance()
            .get(&DataKey::Treasury)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        token_client(&env).transfer(&env.current_contract_address(), &treasury, &amount);
        record(&env, &engineer, EventKind::Slashed, amount);

        env.events()
            .publish((symbol_short!("bond_slsh"),), (engineer, amount));
    }

    /// Withdraws `amount` of the engineer's bond.
    ///
    /// Blocked while a dispute is open, until [`DISPUTE_TIMEOUT_SECS`] has passed since it was
    /// opened. After that deadline the dispute lapses and withdrawal is allowed; its outcome
    /// stays `Pending`. After any slash, requires a good-job streak of at least
    /// [`RECOVERY_STREAK`], unless [`SLASH_EXIT_SECS`] has passed since the most recent slash.
    /// A non-zero remaining bond must stay at or above the minimum.
    pub fn withdraw_bond(env: Env, engineer: Address, amount: i128) {
        ensure_not_paused(&env);
        engineer.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, ContractError::InvalidAmount);
        }
        let mut bond = load_bond(&env, &engineer);
        if bond.dispute_open {
            let deadline = bond.dispute_opened_at.saturating_add(DISPUTE_TIMEOUT_SECS);
            if env.ledger().timestamp() < deadline {
                panic_with_error!(&env, ContractError::DisputeOpen);
            }
            let mut dispute = load_dispute(&env, &engineer, bond.dispute_count);
            dispute.outcome = DisputeOutcome::TimedOut;
            save_dispute(&env, &engineer, &dispute);

            bond.dispute_open = false;
            bond.dispute_opened_at = 0;
            record(&env, &engineer, EventKind::DisputeTimedOut, 0);
            env.events()
                .publish((symbol_short!("disp_tmo"),), (engineer.clone(), dispute.id));
        }
        if amount > bond.staked {
            panic_with_error!(&env, ContractError::InsufficientBond);
        }
        if bond.slashed_total > 0 && bond.good_streak < RECOVERY_STREAK {
            let exit_at = bond.last_slashed_at.saturating_add(SLASH_EXIT_SECS);
            if env.ledger().timestamp() < exit_at {
                panic_with_error!(&env, ContractError::RecoveryIncomplete);
            }
        }
        let remaining = bond.staked - amount;
        if remaining > 0 && remaining < bond_floor_of(&env, &engineer) {
            panic_with_error!(&env, ContractError::BelowMinimumBond);
        }

        bond.staked = remaining;
        save_bond(&env, &engineer, &bond);
        token_client(&env).transfer(&env.current_contract_address(), &engineer, &amount);
        record(&env, &engineer, EventKind::Withdrawn, amount);

        env.events()
            .publish((symbol_short!("bond_wdrw"),), (engineer, amount));
    }

    /// Halts every state-changing call: posting, performance records, disputes, slashing and
    /// withdrawals. Read-only functions stay available. Admin only.
    pub fn pause(env: Env, admin: Address) {
        require_stored_admin(&env, &admin);
        env.storage().instance().set(&DataKey::Paused, &true);
        env.events().publish(
            (symbol_short!("bond_pau"),),
            (admin, env.ledger().timestamp()),
        );
    }

    /// Lifts a pause set by [`EngineerBond::pause`]. Admin only.
    pub fn unpause(env: Env, admin: Address) {
        require_stored_admin(&env, &admin);
        env.storage().instance().set(&DataKey::Paused, &false);
        env.events().publish(
            (symbol_short!("bond_unp"),),
            (admin, env.ledger().timestamp()),
        );
    }

    /// Returns whether state-changing calls are currently blocked.
    pub fn is_paused(env: Env) -> bool {
        is_paused(&env)
    }

    /// True when the engineer's bond meets the minimum and no dispute is open.
    pub fn is_bonded(env: Env, engineer: Address) -> bool {
        let bond = load_bond(&env, &engineer);
        !bond.dispute_open && bond.staked > 0 && bond.staked >= bond_floor_of(&env, &engineer)
    }

    pub fn get_bond(env: Env, engineer: Address) -> Bond {
        load_bond(&env, &engineer)
    }

    pub fn get_history(env: Env, engineer: Address) -> Vec<BondEvent> {
        load_history(&env, &engineer)
    }

    /// Returns up to `limit` history entries for the engineer, oldest first, starting at
    /// `offset`. `limit` is capped at [`MAX_HISTORY`]. An `offset` at or past the end of the
    /// history returns an empty vector.
    pub fn get_history_page(
        env: Env,
        engineer: Address,
        offset: u32,
        limit: u32,
    ) -> Vec<BondEvent> {
        let history = load_history(&env, &engineer);
        let mut page = Vec::new(&env);
        let end = offset
            .saturating_add(limit.min(MAX_HISTORY))
            .min(history.len());
        let mut index = offset;
        while index < end {
            page.push_back(history.get(index).unwrap());
            index += 1;
        }
        page
    }

    /// Number of history entries dropped for this engineer because of [`MAX_HISTORY`].
    pub fn get_history_dropped(env: Env, engineer: Address) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::HistoryDropped(engineer))
            .unwrap_or(0)
    }
}

fn min_bond(env: &Env) -> i128 {
    env.storage().instance().get(&DataKey::MinBond).unwrap_or(0)
}

fn bond_floor_of(env: &Env, engineer: &Address) -> i128 {
    env.storage()
        .persistent()
        .get(&DataKey::BondFloor(engineer.clone()))
        .unwrap_or_else(|| min_bond(env))
}
