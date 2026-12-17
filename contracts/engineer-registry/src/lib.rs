#![no_std]
use shared::error::SharedContractError;
use shared::validation::require_within_bounds;
use shared::{extend_persistent_ttl, require_admin, DEFAULT_TTL_LEDGERS, TTL_THRESHOLD, TTL_TARGET};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, panic_with_error, symbol_short, Address,
    BytesN, Env, String, Symbol, Vec,
};

pub use shared::error::SharedContractError as SharedError;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    CredentialAlreadyRevoked = 1,
    UnauthorizedAdmin = 2,
    EngineerNotFound = 3,
    NotInitialized = 4,
    AdminAlreadyInitialized = 5,
    UntrustedIssuer = 6,
    InvalidCredentialHash = 7,
    Paused = 8,
    CredentialRevoked = 9,
    EngineerAlreadyRegistered = 10,
    IssuerNotFound = 11,
    PendingAdminAlreadyExists = 12,
    InvalidValidityPeriod = 13,
    IssuerRemoved = 14,
    TimelockNotExpired = 15,
    ProposalNotFound = 16,
    CredentialSuspended = 17,
    EngineerAlreadySuspended = 18,
    InvalidSuspensionPeriod = 19,
    BatchRevokeTooLarge = 20,
    CredentialExpired = 21,
    /// Grace period seconds out of the 1-day to 90-day bounds.
    InvalidGracePeriod = 22,
    /// Engineer's specializations do not cover the required task type.
    SpecializationNotCovered = 23,
    InvalidSpecialization = 24,
    SpecializationAlreadyExists = 25,
    UnauthorizedRevoker = 26,
    ServiceAreaRequired = 27,
    InvalidApprenticeship = 28,
    ApprenticeshipNotComplete = 29,
    ConflictOfInterest = 30,
    ConflictOverrideRequired = 31,
    InvalidOnCallSchedule = 32,
    OnCallScheduleNotFound = 33,
    InvalidWorkWindow = 34,
    EngineerUnavailable = 35,
    WorkAssignmentNotFound = 36,
    /// Quality bonus must be between 1 and `MAX_QUALITY_BONUS` points inclusive.
    InvalidReputationBonus = 37,
}

impl From<SharedContractError> for ContractError {
    fn from(e: SharedContractError) -> Self {
        match e {
            SharedContractError::NotInitialized => ContractError::NotInitialized,
            SharedContractError::AlreadyInitialized => ContractError::AdminAlreadyInitialized,
            SharedContractError::UnauthorizedAdmin => ContractError::UnauthorizedAdmin,
            SharedContractError::Paused => ContractError::Paused,
            SharedContractError::TimelockNotExpired => ContractError::TimelockNotExpired,
            SharedContractError::ProposalNotFound => ContractError::ProposalNotFound,
            SharedContractError::PendingAdminAlreadyExists => ContractError::PendingAdminAlreadyExists,
            SharedContractError::InvalidSuspensionPeriod => ContractError::InvalidSuspensionPeriod,
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Engineer {
    pub address: Address,
    pub credential_hash: BytesN<32>,
    pub issuer: Address,
    pub active: bool,
    pub issued_at: u64,
    pub expires_at: u64,
    /// Unix timestamp until which the engineer is suspended; `None` means not suspended.
    pub suspension_end_time: Option<u64>,
    pub reputation_score: u32,
    pub notes: Option<soroban_sdk::String>,
    pub specializations: Vec<Symbol>,
    /// Unix timestamp of the engineer's last activity (submission or update).
    /// Used to apply reputation decay when fetching the score.
    pub last_active_at: u64,
    pub service_regions: Vec<Region>,
    pub tier: EngineerTier,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineerTier {
    Apprentice = 0,
    Full = 1,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Region {
    NorthAmerica = 0,
    LatinAmerica = 1,
    Europe = 2,
    MiddleEastAfrica = 3,
    AsiaPacific = 4,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContinuingEducation {
    pub hours: u32,
    pub completed_at: u64,
    pub topic: Symbol,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Apprenticeship {
    pub mentor: Address,
    pub hours_required: u32,
    pub hours_completed: u32,
    pub approved: bool,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConflictRecord {
    pub asset_id: u64,
    pub overridden: bool,
    pub timestamp: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrainingRecord {
    pub training_type: Symbol,
    pub completion_date: u64,
    pub certificate_hash: BytesN<32>,
    pub issuer: Address,
}

/// A time-bounded emergency on-call assignment.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OnCallSchedule {
    pub schedule_id: u64,
    pub engineer: Address,
    pub region: Region,
    pub starts_at: u64,
    pub ends_at: u64,
    pub active: bool,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssignmentStatus {
    Assigned = 0,
    InProgress = 1,
    Completed = 2,
    Cancelled = 3,
}

/// A declared period in which an engineer can accept work.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AvailabilityWindow {
    pub starts_at: u64,
    pub ends_at: u64,
    pub max_assignments: u32,
}

/// A task assignment with a bounded time window and lifecycle status.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkAssignment {
    pub assignment_id: u64,
    pub engineer: Address,
    pub task_type: Symbol,
    pub starts_at: u64,
    pub ends_at: u64,
    pub status: AssignmentStatus,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineerStatus {
    Active = 0,
    Revoked = 1,
    Expired = 2,
    NotFound = 3,
    Suspended = 4,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CredentialStatus {
    Valid = 0,
    GracePeriod = 1,
    HardExpired = 2,
    Revoked = 3,
    NotFound = 4,
    Suspended = 5,
    Expired = 6,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimelockProposal {
    pub proposed_at: u64,
    pub executed: bool,
}

/// Read-only summary of an engineer's credential state and issuer relationship.
/// Used by off-chain tooling (e.g. `backup.sh`'s `export_engineers`) to export
/// the full engineer registry without needing to know each engineer's address.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineerSummary {
    pub address: Address,
    pub issuer: Address,
    pub credential_hash: BytesN<32>,
    pub active: bool,
    pub issued_at: u64,
    pub expires_at: u64,
    pub suspension_end_time: Option<u64>,
    pub status: CredentialStatus,
}

fn engineer_key(addr: &Address) -> (Symbol, Address) {
    (symbol_short!("ENG"), addr.clone())
}

/// Build a read-only summary from a stored engineer record and its current status.
fn engineer_summary(record: &Engineer, status: CredentialStatus) -> EngineerSummary {
    EngineerSummary {
        address: record.address.clone(),
        issuer: record.issuer.clone(),
        credential_hash: record.credential_hash.clone(),
        active: record.active,
        issued_at: record.issued_at,
        expires_at: record.expires_at,
        suspension_end_time: record.suspension_end_time,
        status,
    }
}

fn revoke_timelock_key(engineer: &Address) -> (Symbol, Address) {
    (symbol_short!("TL_RVK"), engineer.clone())
}

const PAUSED_KEY: Symbol = symbol_short!("PAUSED");
const ENGINEER_COUNT: Symbol = symbol_short!("ENG_CNT");
#[allow(dead_code)]
const REG_ENG_TOPIC: Symbol = symbol_short!("REG_ENG");
const REVOKE_TOPIC: Symbol = symbol_short!("REV_CRED");
const REVOKE_PROPOSED_TOPIC: Symbol = symbol_short!("PROP_RVK");
const SUSPEND_TOPIC: Symbol = symbol_short!("SUSP_ENG");
#[allow(dead_code)]
const UNSUSPEND_TOPIC: Symbol = symbol_short!("UNSUSP_E");
const MIN_VALIDITY_PERIOD: u64 = 86_400;
const EVENT_PROP_ADMIN: Symbol = symbol_short!("PROP_ADM");
const TIMELOCK_DELAY_SECS: u64 = 48 * 60 * 60;
/// Grace period allowing engineers to work after credential expiry (7 days).
#[allow(dead_code)]
const GRACE_PERIOD_SECS: u64 = 7 * 86_400;
/// Default grace period constant used by `get_grace_period` fallback and the public API.
const DEFAULT_GRACE_PERIOD_SECS: u64 = GRACE_PERIOD_SECS;
const GRACE_PERIOD_KEY: Symbol = symbol_short!("GRACE_P");
const MAX_BATCH_REVOKE: u32 = 50;
const DEPLOYER_KEY: Symbol = symbol_short!("DEPLOYER");
const ENGINEER_LIST: Symbol = symbol_short!("ENG_LIST");
const CE_KEY: Symbol = symbol_short!("CE");
const APP_KEY: Symbol = symbol_short!("APP");
const INTEREST_KEY: Symbol = symbol_short!("INTEREST");
const CONFLICT_HISTORY_KEY: Symbol = symbol_short!("COI_HIST");
const CONFLICT_OVERRIDE_KEY: Symbol = symbol_short!("COI_OVR");
const CE_REQUIREMENT_KEY: Symbol = symbol_short!("CE_REQ");
const ON_CALL_KEY: Symbol = symbol_short!("ON_CALL");
const NEXT_ON_CALL_ID_KEY: Symbol = symbol_short!("NXT_OC");
const AVAILABILITY_KEY: Symbol = symbol_short!("AVAIL");
const AVAILABILITY_SET_TOPIC: Symbol = symbol_short!("AVAIL_SET");
const WORKLOAD_KEY: Symbol = symbol_short!("WORK");
const NEXT_ASSIGNMENT_ID_KEY: Symbol = symbol_short!("NXT_ASG");
/// Default reputation decay interval: 90 days in seconds (#1315)
const DEFAULT_DECAY_INTERVAL_SECS: u64 = 90 * 86_400;
/// Default decay rate: 5% per interval (#1315)
const DEFAULT_DECAY_RATE_BPS: u32 = 500; // 5% in basis points
/// Maximum reputation score an engineer can reach (#1742 cap).
const MAX_REPUTATION: u32 = 1000;
/// Largest single quality bonus an admin may award in one call (#1742).
const MAX_QUALITY_BONUS: u32 = 50;
const QUALITY_BONUS_EVENT: Symbol = symbol_short!("QUAL_BON");

fn is_paused(env: &Env) -> bool {
    env.storage().persistent().get(&PAUSED_KEY).unwrap_or(false)
}

/// Calculate decayed reputation based on time since last activity.
/// Returns the reputation score after applying decay if the inactive period exceeds the threshold.
/// Decay is applied at DEFAULT_DECAY_RATE_BPS per DEFAULT_DECAY_INTERVAL_SECS.
fn apply_reputation_decay(engineer: &Engineer, now: u64) -> u32 {
    let time_inactive = now.saturating_sub(engineer.last_active_at);
    if time_inactive < DEFAULT_DECAY_INTERVAL_SECS {
        // No decay yet
        return engineer.reputation_score;
    }

    // Calculate number of intervals elapsed
    let intervals_elapsed = time_inactive / DEFAULT_DECAY_INTERVAL_SECS;

    // Apply decay: score *= (1 - decay_rate)^intervals_elapsed
    // For efficiency, approximate with linear decay: score * (1 - decay_rate * intervals_elapsed)
    // But cap at minimum 0 to avoid underflow
    let decay_factor_bps = DEFAULT_DECAY_RATE_BPS as u64 * intervals_elapsed;
    if decay_factor_bps >= 10_000 {
        // Complete decay
        0u32
    } else {
        let remaining_bps = 10_000u64 - decay_factor_bps;
        ((engineer.reputation_score as u64 * remaining_bps / 10_000u64) as u32)
    }
}

fn ensure_not_paused(env: &Env) {
    if is_paused(env) {
        panic_with_error!(env, ContractError::Paused);
    }
}

/// Returns `true` if the engineer is currently within a suspension window.
fn is_suspended(record: &Engineer, now: u64) -> bool {
    match record.suspension_end_time {
        Some(end) => now < end,
        None => false,
    }
}

fn require_revoke_timelock_ready(env: &Env, engineer: &Address) {
    let key = revoke_timelock_key(engineer);
    let mut proposal: TimelockProposal = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::ProposalNotFound));
    if proposal.executed {
        panic_with_error!(env, ContractError::ProposalNotFound);
    }
    if env
        .ledger()
        .timestamp()
        .saturating_sub(proposal.proposed_at)
        < TIMELOCK_DELAY_SECS
    {
        panic_with_error!(env, ContractError::TimelockNotExpired);
    }
    proposal.executed = true;
    env.storage().persistent().set(&key, &proposal);
    extend_persistent_ttl(&env, &key);
}

fn upgrade_timelock_key() -> (Symbol, Symbol) {
    (symbol_short!("TL_GLOB"), symbol_short!("UPGRADE"))
}

fn require_upgrade_timelock_ready(env: &Env) {
    let key = upgrade_timelock_key();
    let mut proposal: TimelockProposal = env
        .storage()
        .persistent()
        .get(&key)
        .unwrap_or_else(|| panic_with_error!(env, ContractError::ProposalNotFound));
    if proposal.executed {
        panic_with_error!(env, ContractError::ProposalNotFound);
    }
    if env
        .ledger()
        .timestamp()
        .saturating_sub(proposal.proposed_at)
        < TIMELOCK_DELAY_SECS
    {
        panic_with_error!(env, ContractError::TimelockNotExpired);
    }
    proposal.executed = true;
    env.storage().persistent().set(&key, &proposal);
    extend_persistent_ttl(&env, &key);
}

fn admin_key() -> Symbol {
    symbol_short!("ADMIN")
}

fn pending_admin_key() -> Symbol {
    symbol_short!("PADMIN")
}

fn trusted_key(issuer: &Address) -> (Symbol, Address) {
    (symbol_short!("TRUSTED"), issuer.clone())
}

fn issuer_engineers_key(issuer: &Address) -> (Symbol, Address) {
    (symbol_short!("ISS_ENGS"), issuer.clone())
}

fn training_key(engineer: &Address) -> (Symbol, Address) {
    (symbol_short!("TRAIN"), engineer.clone())
}

/// Returns the key for the authoritative trusted-issuer list in instance storage.
/// This list MUST NOT expire: TTL must be extended on every write so that
/// `get_trusted_issuers` never returns a stale empty vec while individual
/// `trusted_key` entries are still active.
fn issuer_list_key() -> Symbol {
    symbol_short!("ISS_LIST")
}

#[contract]
pub struct EngineerRegistry;

#[contractimpl]
impl EngineerRegistry {
    /// Returns a summary of every registered engineer, including credential state
    /// and issuer relationship. Intended for off-chain backup/export tooling.
    pub fn get_engineers(env: Env) -> Vec<EngineerSummary> {
        let addresses: Vec<Address> = env
            .storage()
            .persistent()
            .get(&ENGINEER_LIST)
            .unwrap_or_else(|| Vec::new(&env));
        let now = env.ledger().timestamp();
        let mut out: Vec<EngineerSummary> = Vec::new(&env);
        for addr in addresses.iter() {
            let key = engineer_key(&addr);
            if let Some(record) = env.storage().persistent().get::<_, Engineer>(&key) {
                let status = Self::verify_engineer(env.clone(), addr.clone(), None);
                out.push_back(engineer_summary(&record, status));
            }
        }
        out
    }

    /// Store the deployer address at deploy time.
    pub fn __constructor(env: Env, deployer: Address) {
        env.storage().instance().set(&DEPLOYER_KEY, &deployer);
        env.storage()
            .instance()
            .extend_ttl(DEFAULT_TTL_LEDGERS, DEFAULT_TTL_LEDGERS);
    }

    /// Propose the revocation of an engineer's credential.
    /// The revocation is subject to a timelock before it can be executed.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer whose credential is being revoked
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    pub fn propose_revoke_credential(env: Env, engineer: Address) {
        ensure_not_paused(&env);
        let record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.issuer.require_auth();
        let key = revoke_timelock_key(&engineer);
        let proposed_at = env.ledger().timestamp();
        env.storage().persistent().set(
            &key,
            &TimelockProposal {
                proposed_at,
                executed: false,
            },
        );
        extend_persistent_ttl(&env, &key);
        env.events().publish(
            (REVOKE_PROPOSED_TOPIC, engineer.clone()),
            (record.issuer.clone(), engineer, proposed_at),
        );
    }

    /// Execute a pending engineer credential revocation after its timelock has expired.
    ///
    /// # Arguments
    /// * `caller` - The address executing the revocation; must be the engineer's
    ///   original issuer or the contract admin
    /// * `engineer` - The address of the engineer whose credential revocation is being executed
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    /// - [`ContractError::UnauthorizedRevoker`] if `caller` is neither the issuer nor the admin
    /// - [`ContractError::TimelockNotReady`] if the revocation timelock is not yet ready
    pub fn execute_revoke_credential(env: Env, caller: Address, engineer: Address) {
        require_revoke_timelock_ready(&env, &engineer);
        Self::revoke_credential(env, caller, engineer);
    }

    /// Register a new engineer with their credential information.
    /// Only trusted issuers can register engineers.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer being registered
    /// * `credential_hash` - SHA-256 hash of the engineer's credentials (32 bytes; as hex string: 64 characters)
    /// * `issuer` - The trusted issuer address registering the engineer
    /// * `validity_period` - Duration in seconds for which the credentials are valid
    /// * `notes` - Optional specialization note (e.g. "Certified: High-Voltage Generators")
    ///
    /// # Panics
    /// - [`ContractError::UntrustedIssuer`] if the issuer is not in the trusted list
    /// - [`ContractError::InvalidCredentialHash`] if credential hash is all zeros
    /// - [`ContractError::EngineerAlreadyRegistered`] if an active engineer record already exists
    pub fn register_engineer(
        env: Env,
        engineer: Address,
        credential_hash: BytesN<32>,
        issuer: Address,
        validity_period: u64,
        notes: Option<String>,
    ) {
        ensure_not_paused(&env);
        issuer.require_auth();
        if !env.storage().instance().has(&trusted_key(&issuer)) {
            panic_with_error!(&env, ContractError::UntrustedIssuer);
        }
        if credential_hash == BytesN::from_array(&env, &[0u8; 32]) {
            panic_with_error!(&env, ContractError::InvalidCredentialHash);
        }
        if validity_period == 0 {
            panic_with_error!(&env, ContractError::InvalidValidityPeriod);
        }
        require_within_bounds(
            validity_period,
            MIN_VALIDITY_PERIOD,
            u64::MAX,
            "validity_period",
        );

        // Check if an engineer record already exists and is *not revoked*.
        // Re-registering would otherwise silently overwrite credentials.
        if let Some(existing) = env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            if existing.active {
                panic_with_error!(&env, ContractError::EngineerAlreadyRegistered);
            }
            // existing is present but not active (revoked) => allow re-registration.
        }

        let now = env.ledger().timestamp();
        let record = Engineer {
            address: engineer.clone(),
            credential_hash: credential_hash.clone(),
            issuer: issuer.clone(),
            active: true,
            issued_at: now,
            expires_at: now + validity_period,
            suspension_end_time: None,
            reputation_score: 0,
            notes,
            specializations: Vec::new(&env),
            last_active_at: now,
            service_regions: Vec::new(&env),
            tier: EngineerTier::Full,
        };
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);
        extend_persistent_ttl(&env, &engineer_key(&engineer));

        // Track issuer → engineers mapping (avoid duplicates on re-registration after revoke)
        let mut list: Vec<Address> = env
            .storage()
            .persistent()
            .get(&issuer_engineers_key(&issuer))
            .unwrap_or(Vec::new(&env));
        if !list.contains(engineer.clone()) {
            list.push_back(engineer.clone());
        }
        env.storage()
            .persistent()
            .set(&issuer_engineers_key(&issuer), &list);
        extend_persistent_ttl(&env, &issuer_engineers_key(&issuer));
        let mut engineers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&ENGINEER_LIST)
            .unwrap_or(Vec::new(&env));
        if !engineers.contains(engineer.clone()) {
            engineers.push_back(engineer.clone());
            env.storage().persistent().set(&ENGINEER_LIST, &engineers);
            extend_persistent_ttl(&env, &ENGINEER_LIST);
        }

        // Increment engineer count
        let count: u32 = env.storage().persistent().get(&ENGINEER_COUNT).unwrap_or(0);
        env.storage().persistent().set(&ENGINEER_COUNT, &(count + 1));
        extend_persistent_ttl(&env, &ENGINEER_COUNT);
        env.storage()
            .persistent()
            .set(&ENGINEER_COUNT, &(count + 1));
        env.storage()
            .persistent()
            .extend_ttl(&ENGINEER_COUNT, TTL_THRESHOLD, TTL_TARGET);

        // Emit engineer registration event
        env.events().publish(
            (REG_ENG_TOPIC,),
            (
                engineer.clone(),
                credential_hash.clone(),
                issuer.clone(),
                now,
            ),
        );
    }

    /// Verify if an engineer has valid, active credentials with detailed status.
    /// Distinguishes between valid, expired, revoked, and never-registered engineers.
    ///
    /// This is a read-only call and intentionally bypasses the pause guard.
    /// Blocking reads during a pause would prevent the lifecycle contract from
    /// checking credentials at all, which is worse than returning a stale result.
    /// Write operations (register, revoke, renew) remain blocked while paused.
    ///
    /// # Arguments
    /// * `engineer`               - The address of the engineer to verify
    /// * `required_specialization` - Optional task-type symbol that the engineer
    ///                               must hold a specialization for. Pass `None`
    ///                               to skip the specialization check.
    ///
    /// # Returns
    /// A CredentialStatus enum:
    /// - `CredentialStatus::Valid` if the engineer has active, non-expired credentials
    ///   (and, when specified, the required specialization)
    /// - `CredentialStatus::HardExpired` if the engineer exists but credentials are expired
    /// - `CredentialStatus::Revoked` if the engineer exists but credentials are revoked
    /// - `CredentialStatus::NotFound` if the engineer was never registered
    /// - Panics with [`ContractError::SpecializationNotCovered`] if the engineer is
    ///   otherwise valid but lacks the required specialization
    pub fn verify_engineer(
        env: Env,
        engineer: Address,
        required_specialization: Option<Symbol>,
    ) -> CredentialStatus {
        match env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            Some(e) => {
                if !e.active {
                    CredentialStatus::Revoked
                } else if is_suspended(&e, env.ledger().timestamp()) {
                    CredentialStatus::Suspended
                } else if !Self::verify_engineer_ce_compliance(env.clone(), engineer.clone()) {
                    CredentialStatus::Suspended
                } else if !env.storage().instance().has(&trusted_key(&e.issuer)) {
                    // The issuer that credentialed this engineer is no longer trusted.
                    CredentialStatus::Revoked
                } else if env.ledger().timestamp() < e.expires_at {
                    // Credential is valid — now check specialization if requested.
                    if let Some(required) = required_specialization {
                        let mut covered = false;
                        for spec in e.specializations.iter() {
                            if spec == required {
                                covered = true;
                                break;
                            }
                        }
                        if !covered {
                            panic_with_error!(&env, ContractError::SpecializationNotCovered);
                        }
                    }
                    CredentialStatus::Valid
                } else {
                    CredentialStatus::HardExpired
                }
            }
            None => CredentialStatus::NotFound,
        }
    }

    /// Verify multiple engineers in a single call.
    /// Results are returned in the same order as the input vec.
    ///
    /// # Arguments
    /// * `engineers` - Vec of engineer addresses to verify
    ///
    /// # Returns
    /// `Vec<CredentialStatus>` where each element indicates the credential status
    /// of the corresponding engineer (Valid, Expired, Revoked, or NotFound)
    pub fn batch_verify_engineers(env: Env, engineers: Vec<Address>) -> Vec<CredentialStatus> {
        let now = env.ledger().timestamp();
        let mut results: Vec<CredentialStatus> = Vec::new(&env);
        for engineer in engineers.iter() {
            let status = match env
                .storage()
                .persistent()
                .get::<_, Engineer>(&engineer_key(&engineer))
            {
                Some(e) => {
                    if !e.active {
                        CredentialStatus::Revoked
                    } else if is_suspended(&e, now) {
                        CredentialStatus::Suspended
                    } else if now < e.expires_at {
                        CredentialStatus::Valid
                    } else {
                        CredentialStatus::HardExpired
                    }
                }
                None => CredentialStatus::NotFound,
            };
            results.push_back(status);
        }
        results
    }

    /// Revoke an engineer's credentials, making them inactive.
    /// Only the original issuer or the contract admin can revoke credentials.
    ///
    /// # Arguments
    /// * `caller` - The address performing the revocation; must be the engineer's
    ///   original issuer or the contract admin
    /// * `engineer` - The address of the engineer whose credentials should be revoked
    ///
    /// # Authorization
    /// Requires a signature from `caller`, and `caller` must match either the
    /// original issuer stored in the engineer's record or the contract admin.
    /// A different trusted issuer cannot revoke another issuer's engineer.
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if no engineer exists with the given address
    /// - [`ContractError::UnauthorizedRevoker`] if `caller` is neither the issuer nor the admin
    /// - [`ContractError::CredentialAlreadyRevoked`] if the credentials are already revoked
    pub fn revoke_credential(env: Env, caller: Address, engineer: Address) {
        ensure_not_paused(&env);
        caller.require_auth();
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        let stored_admin = Self::get_admin(env.clone());
        if caller != record.issuer && caller != stored_admin {
            panic_with_error!(&env, ContractError::UnauthorizedRevoker);
        }
        if !record.active {
            panic_with_error!(&env, ContractError::CredentialAlreadyRevoked);
        }
        let timestamp = env.ledger().timestamp();
        let _credential_hash = record.credential_hash.clone();
        let _revoked_by = record.issuer.clone();
        // Extend TTL before write to ensure consistency even on near-expired entries
        extend_persistent_ttl(&env, &engineer_key(&engineer));
        record.active = false;
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);

        // Emit credential revocation event
        let timestamp = env.ledger().timestamp();
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("REV_CRED")),
            (
                record.issuer.clone(),
                timestamp,
                engineer.clone(),
            ),
        );
        env.events().publish(
            (REVOKE_TOPIC, engineer.clone()),
            (
                engineer.clone(),
                record.credential_hash.clone(),
                record.issuer.clone(),
                timestamp,
            ),
        );
    }

    /// Renew an engineer's credential by extending the expiry.
    /// Only the original issuer can renew credentials.
    ///
    /// ## Renewal semantics
    ///
    /// The new `expires_at` is calculated as:
    /// - **Not yet expired or in grace period**: `current expires_at + new_validity_period`
    ///   (remaining validity is preserved; the new period is stacked on top)
    /// - **Hard-expired**: Renewal is rejected; re-issuance is required
    /// - **Revoked**: Renewal is rejected
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer whose credential should be renewed
    /// * `new_validity_period` - Duration in seconds to add to the credential's expiry
    ///   (stacked on top of remaining validity when not hard-expired)
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if no engineer exists with the given address
    /// - [`ContractError::CredentialRevoked`] if the credential has been revoked
    /// - [`ContractError::CredentialExpired`] if the credential is hard-expired (re-issuance required)
    /// - [`ContractError::IssuerRemoved`] if the issuer is no longer trusted
    /// - [`ContractError::InvalidValidityPeriod`] if `new_validity_period` is below the minimum
    pub fn renew_credential(env: Env, engineer: Address, new_validity_period: u64) {
        ensure_not_paused(&env);
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.issuer.require_auth();
        if !env.storage().instance().has(&trusted_key(&record.issuer)) {
            panic_with_error!(&env, ContractError::IssuerRemoved);
        }
        if !record.active {
            panic_with_error!(&env, ContractError::CredentialRevoked);
        }
        // Check if credential is hard-expired; renewal requires re-issuance
        let grace_period: u64 = env
            .storage()
            .persistent()
            .get(&GRACE_PERIOD_KEY)
            .unwrap_or(DEFAULT_GRACE_PERIOD_SECS);
        let now = env.ledger().timestamp();
        if now >= record.expires_at + grace_period {
            panic_with_error!(&env, ContractError::CredentialExpired);
        }
        if new_validity_period < MIN_VALIDITY_PERIOD {
            panic_with_error!(&env, ContractError::InvalidValidityPeriod);
        }
        require_within_bounds(
            new_validity_period,
            MIN_VALIDITY_PERIOD,
            u64::MAX,
            "new_validity_period",
        );
        let renewed_at = env.ledger().timestamp();
        let previous_expires_at = record.expires_at;
        let renewal_base = if previous_expires_at > renewed_at {
            previous_expires_at
        } else {
            renewed_at
        };
        record.expires_at = renewal_base + new_validity_period;
        extend_persistent_ttl(&env, &engineer_key(&engineer));
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);

        env.events().publish(
            (symbol_short!("RNW_CRED"), engineer.clone()),
            (
                record.issuer.clone(),
                previous_expires_at,
                record.expires_at,
                renewed_at,
            ),
        );
    }

    /// Retrieve complete engineer information by address.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer to retrieve
    ///
    /// # Returns
    /// The complete Engineer struct with all credential information
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if no engineer exists with the given address
    pub fn get_engineer(env: Env, engineer: Address) -> Engineer {
        env.storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound))
    }

    /// Get the status of an engineer's credential.
    /// Distinguishes between active, revoked, expired, and not found states.
    ///
    /// # Returns
    /// An EngineerStatus enum indicating the credential state
    pub fn get_engineer_status(env: Env, engineer: Address) -> EngineerStatus {
        match env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            Some(e) => {
                if !e.active {
                    EngineerStatus::Revoked
                } else if is_suspended(&e, env.ledger().timestamp()) {
                    EngineerStatus::Suspended
                } else if !Self::verify_engineer_ce_compliance(env.clone(), engineer.clone()) {
                    EngineerStatus::Suspended
                } else if env.ledger().timestamp() >= e.expires_at {
                    EngineerStatus::Expired
                } else {
                    EngineerStatus::Active
                }
            }
            None => EngineerStatus::NotFound,
        }
    }

    /// Get the detailed credential status with grace period support.
    /// Distinguishes between valid, in grace period, hard-expired, revoked, and not found.
    /// Grace period is configurable via [`set_grace_period`] (default: 7 days).
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer to check
    ///
    /// # Returns
    /// A CredentialStatus enum with the detailed credential state
    pub fn get_credential_status(env: Env, engineer: Address) -> CredentialStatus {
        let grace_period: u64 = env
            .storage()
            .persistent()
            .get(&GRACE_PERIOD_KEY)
            .unwrap_or(DEFAULT_GRACE_PERIOD_SECS);
        match env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            Some(e) => {
                if !e.active {
                    CredentialStatus::Revoked
                } else {
                    let now = env.ledger().timestamp();
                    if is_suspended(&e, now) {
                        CredentialStatus::Suspended
                    } else if now < e.expires_at {
                        CredentialStatus::Valid
                    } else if now < e.expires_at + grace_period {
                        CredentialStatus::GracePeriod
                    } else {
                        CredentialStatus::HardExpired
                    }
                }
            }
            None => CredentialStatus::NotFound,
        }
    }

    /// Lightweight check to determine if an engineer is currently active.
    /// Returns false for unknown addresses instead of panicking.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer to check
    ///
    /// # Returns
    /// true if the engineer exists, has active credentials, and is not expired or in grace period expiry
    pub fn is_engineer_active(env: Env, engineer: Address) -> bool {
        match env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            Some(e) => {
                e.active
                    && !is_suspended(&e, env.ledger().timestamp())
                    && env.ledger().timestamp() < e.expires_at
            }
            None => false,
        }
    }

    /// Initialize the admin address for the contract.
    /// This function should be called once immediately after deployment.
    ///
    /// # Arguments
    /// * `deployer` - The address of the contract deployer; must sign this transaction.
    /// * `admin` - The address that will have administrative privileges
    ///
    /// # Panics
    /// - [`ContractError::AdminAlreadyInitialized`] if admin has already been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if deployer is not the transaction invoker
    pub fn initialize_admin(env: Env, deployer: Address, admin: Address) {
        deployer.require_auth();
        let stored_deployer: Address = env
            .storage()
            .instance()
            .get(&DEPLOYER_KEY)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if deployer != stored_deployer {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if env.storage().instance().has(&admin_key()) {
            panic_with_error!(&env, ContractError::AdminAlreadyInitialized);
        }
        env.storage().instance().set(&admin_key(), &admin);
        env.storage()
            .instance()
            .extend_ttl(TTL_THRESHOLD, TTL_TARGET);
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("INIT_ADM")),
            (admin, env.ledger().timestamp()),
        );
    }

    /// Get the current admin address of the contract.
    ///
    /// # Returns
    /// The address of the current administrator
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    pub fn get_admin(env: Env) -> Address {
        env.storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized))
    }

    /// Propose a new admin address (step 1 of 2-step transfer).
    /// Only the current admin can propose a new admin.
    ///
    /// # Arguments
    /// * `admin` - The current admin address
    /// * `new_admin` - The address to propose as the new admin
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the current admin
    /// - [`ContractError::PendingAdminAlreadyExists`] if a pending admin already exists
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) {
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if env.storage().instance().has(&pending_admin_key()) {
            panic_with_error!(&env, ContractError::PendingAdminAlreadyExists);
        }
        env.storage()
            .instance()
            .set(&pending_admin_key(), &new_admin);
        env.storage().instance().extend_ttl(DEFAULT_TTL_LEDGERS, DEFAULT_TTL_LEDGERS);
        env.events()
            .publish((EVENT_PROP_ADMIN,), (admin.clone(), new_admin.clone()));
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("PROP_ADM")),
            (admin, env.ledger().timestamp(), new_admin),
        );
    }

    /// Accept the admin transfer (step 2 of 2-step transfer).
    /// Only the pending admin can accept and become the new admin.
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if no pending admin exists
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the pending admin
    pub fn accept_admin(env: Env) {
        let pending_admin: Address = env
            .storage()
            .instance()
            .get(&pending_admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        pending_admin.require_auth();
        env.storage().instance().set(&admin_key(), &pending_admin);
        env.storage().instance().remove(&pending_admin_key());
        env.storage().instance().extend_ttl(DEFAULT_TTL_LEDGERS, DEFAULT_TTL_LEDGERS);
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("ADMIN_SET")),
            (pending_admin.clone(), env.ledger().timestamp()),
        );
        env.events()
            .publish((symbol_short!("ADMIN_SET"),), (pending_admin,));
    }

    /// Cancel a pending admin transfer proposal.
    /// Only the current admin can cancel. Clears the pending admin entry so the
    /// proposed address can no longer call `accept_admin`.
    ///
    /// # Arguments
    /// * `admin` - The current admin address (must match stored admin)
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the current admin
    /// - [`ContractError::ProposalNotFound`] if no pending admin proposal exists
    pub fn cancel_admin_proposal(env: Env, admin: Address) {
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if !env.storage().instance().has(&pending_admin_key()) {
            panic_with_error!(&env, ContractError::ProposalNotFound);
        }
        env.storage().instance().remove(&pending_admin_key());
        env.storage().instance().extend_ttl(TTL_THRESHOLD, TTL_TARGET);
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("ADM_CNCL")),
            (admin.clone(), env.ledger().timestamp()),
        );
        env.events().publish(
            (symbol_short!("ADM_CNCL"),),
            (admin,),
        );
    }

    /// Admin-only function to pause the contract.
    ///
    /// When paused, all state-modifying operations return [`ContractError::Paused`].
    /// Read-only functions (e.g. [`verify_engineer`], [`get_engineer`]) remain available.
    ///
    /// # Arguments
    /// * `admin` - The address that must match the stored admin
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` does not match the stored admin
    pub fn pause(env: Env, admin: Address) {
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        env.storage().persistent().set(&PAUSED_KEY, &true);
        extend_persistent_ttl(&env, &PAUSED_KEY);
        env.events()
            .publish((symbol_short!("PAUSED"),), (admin.clone(),));
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("PAUSED")),
            (admin, env.ledger().timestamp()),
        );
    }

    /// Admin-only function to unpause the contract.
    ///
    /// Resumes normal contract operation after a [`pause`] call. All state-modifying
    /// functions become available again once unpaused.
    ///
    /// # Arguments
    /// * `admin` - The address that must match the stored admin
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` does not match the stored admin
    pub fn unpause(env: Env, admin: Address) {
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        env.storage().persistent().set(&PAUSED_KEY, &false);
        extend_persistent_ttl(&env, &PAUSED_KEY);
        env.events()
            .publish((symbol_short!("UNPAUSED"),), (admin.clone(),));
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("UNPAUSED")),
            (admin, env.ledger().timestamp()),
        );
    }

    /// Check if the contract is currently paused.
    ///
    /// # Returns
    /// `true` if paused; `false` otherwise
    pub fn is_paused(env: Env) -> bool {
        is_paused(&env)
    }

    /// Admin-only function to set the configurable grace period for credential renewal.
    /// After a credential expires, engineers within the grace window still show as
    /// [`CredentialStatus::GracePeriod`] rather than [`CredentialStatus::HardExpired`].
    ///
    /// # Arguments
    /// * `admin` - The current admin address
    /// * `secs`  - Grace period in seconds (must be between 1 day and 90 days)
    ///
    /// # Panics
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the current admin
    /// - [`ContractError::InvalidGracePeriod`] if `secs` is outside the valid range
    pub fn set_grace_period(env: Env, admin: Address, secs: u64) {
        ensure_not_paused(&env);
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }

        // Validate: 1 day ≤ secs ≤ 90 days
        const MIN_GRACE: u64 = 86_400;       // 1 day
        const MAX_GRACE: u64 = 7_776_000;    // 90 days
        if secs < MIN_GRACE || secs > MAX_GRACE {
            panic_with_error!(&env, ContractError::InvalidGracePeriod);
        }

        env.storage().persistent().set(&GRACE_PERIOD_KEY, &secs);
        extend_persistent_ttl(&env, &GRACE_PERIOD_KEY);
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("SET_GRACE")), (admin.clone(), secs));
        env.storage()
            .persistent()
            .extend_ttl(&GRACE_PERIOD_KEY, TTL_THRESHOLD, TTL_TARGET);

        env.events().publish(
            (symbol_short!("GRACE_P"), admin.clone()),
            (secs, env.ledger().timestamp()),
        );
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("SET_GRACE")),
            (admin.clone(), secs),
        );
    }

    /// Returns the current grace period in seconds.
    /// If never set by admin, returns the default (7 days = 604_800 seconds).
    pub fn get_grace_period(env: Env) -> u64 {
        env.storage()
            .persistent()
            .get(&GRACE_PERIOD_KEY)
            .unwrap_or(DEFAULT_GRACE_PERIOD_SECS)
    }

    /// Check if an issuer is in the trusted issuers list.
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer to check
    ///
    /// # Returns
    /// `true` if the issuer is trusted; `false` otherwise
    pub fn is_trusted_issuer(env: Env, issuer: Address) -> bool {
        env.storage().instance().has(&trusted_key(&issuer))
    }

    /// Get the list of all trusted issuer addresses.
    ///
    /// # Returns
    /// A Vec containing all trusted issuer addresses
    pub fn get_trusted_issuers(env: Env) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&issuer_list_key())
            .unwrap_or(Vec::new(&env))
    }

    /// Admin-only function to add a new trusted issuer.
    /// Only admins can modify the trusted issuers list.
    ///
    /// # Arguments
    /// * `admin` - The admin address that must match the stored admin
    /// * `issuer` - The address of the issuer to add as trusted
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the admin
    pub fn add_trusted_issuer(env: Env, admin: Address, issuer: Address) {
        ensure_not_paused(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if stored_admin != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        env.storage().instance().set(&trusted_key(&issuer), &());
        let mut list: Vec<Address> = env
            .storage()
            .instance()
            .get(&issuer_list_key())
            .unwrap_or(Vec::new(&env));
        if !list.contains(issuer.clone()) {
            list.push_back(issuer.clone());
            env.storage().instance().set(&issuer_list_key(), &list);
            env.storage()
                .instance()
                .extend_ttl(TTL_THRESHOLD, TTL_TARGET);
            env.events()
                .publish((symbol_short!("ISS_ADD"), admin.clone()), (issuer.clone(),));
            env.events().publish(
                (symbol_short!("ADM_AUD"), symbol_short!("ISS_ADD")),
                (admin, env.ledger().timestamp(), issuer),
            );
        } else {
            env.storage()
                .instance()
                .extend_ttl(TTL_THRESHOLD, TTL_TARGET);
        }
    }

    /// Admin-only function to remove a trusted issuer.
    /// Only admins can modify the trusted issuers list.
    ///
    /// # Arguments
    /// * `admin` - The admin address that must match the stored admin
    /// * `issuer` - The address of the issuer to remove from trusted list
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the admin
    pub fn remove_trusted_issuer(env: Env, admin: Address, issuer: Address) {
        ensure_not_paused(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if stored_admin != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }

        // Check if issuer exists before removing
        if !env.storage().instance().has(&trusted_key(&issuer)) {
            panic_with_error!(&env, ContractError::IssuerNotFound);
        }

        env.storage().instance().remove(&trusted_key(&issuer));
        let list: Vec<Address> = env
            .storage()
            .instance()
            .get(&issuer_list_key())
            .unwrap_or(Vec::new(&env));
        let mut new_list: Vec<Address> = Vec::new(&env);
        for addr in list.iter() {
            if addr != issuer {
                new_list.push_back(addr);
            }
        }
        env.storage().instance().set(&issuer_list_key(), &new_list);
        env.storage()
            .instance()
            .extend_ttl(TTL_THRESHOLD, TTL_TARGET);

        // Revoke all active engineers registered by this issuer
        let engineers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&issuer_engineers_key(&issuer))
            .unwrap_or(Vec::new(&env));
        for engineer in engineers.iter() {
            if let Some(mut record) = env
                .storage()
                .persistent()
                .get::<_, Engineer>(&engineer_key(&engineer))
            {
                if record.active {
                    record.active = false;
                    extend_persistent_ttl(&env, &engineer_key(&engineer));
                    env.storage()
                        .persistent()
                        .set(&engineer_key(&engineer), &record);
                }
            }
        }

        env.events()
            .publish((symbol_short!("ISS_RM"), admin.clone()), (issuer.clone(),));
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("ISS_RM")),
            (admin, env.ledger().timestamp(), issuer),
        );
    }

    /// Admin-only function to register a new trusted issuer.
    ///
    /// Multiple certification bodies (e.g. ASME, IEEE, NFPA) can be trusted to
    /// credential engineers. The stored admin must authorize the call.
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer to add as trusted
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if the caller is not the admin
    pub fn register_issuer(env: Env, issuer: Address) {
        let admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        Self::add_trusted_issuer(env, admin, issuer);
    }

    /// Admin-only function to revoke a trusted issuer.
    ///
    /// Removing an issuer also revokes all active engineers it credentialed and
    /// causes [`verify_engineer`] to report their credentials as revoked.
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer to remove from the trusted list
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if the caller is not the admin
    /// - [`ContractError::IssuerNotFound`] if the issuer is not currently trusted
    pub fn revoke_issuer(env: Env, issuer: Address) {
        let admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        Self::remove_trusted_issuer(env, admin, issuer);
    }

    /// Get all engineer addresses that have been credentialed by a specific issuer.
    /// This includes both active and revoked engineers (historical registry).
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer to query
    ///
    /// # Returns
    /// A Vec containing all engineer addresses credentialed by the given issuer
    pub fn get_engineers_by_issuer(env: Env, issuer: Address) -> Vec<Address> {
        env.storage()
            .persistent()
            .get(&issuer_engineers_key(&issuer))
            .unwrap_or(Vec::new(&env))
    }

    /// Return only the active, non-expired engineer addresses credentialed by a specific issuer.
    ///
    /// Filters the full issuer → engineers list (see [`get_engineers_by_issuer`]) to include
    /// only engineers whose credentials are currently in [`EngineerStatus::Active`] state —
    /// i.e. the record exists, `active = true`, and the expiry timestamp has not been reached.
    ///
    /// This is a convenience view for issuers who need to audit their live credentialed
    /// workforce without iterating over revoked or expired entries.
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer whose active engineers should be listed
    ///
    /// # Returns
    /// A `Vec<Address>` of engineer addresses with currently active credentials (empty if none)
    pub fn get_active_engineers_by_issuer(env: Env, issuer: Address) -> Vec<Address> {
        let engineers = Self::get_engineers_by_issuer(env.clone(), issuer);
        let mut active_engineers = Vec::new(&env);
        for engineer in engineers.iter() {
            if Self::get_engineer_status(env.clone(), engineer.clone()) == EngineerStatus::Active {
                active_engineers.push_back(engineer);
            }
        }
        active_engineers
    }

    /// Return the total number of engineer addresses that have been credentialed by a specific issuer.
    ///
    /// Counts both active and revoked/expired engineers — this is a historical count of all
    /// engineers ever registered under the given issuer, not just currently active ones.
    /// Use [`get_active_engineers_by_issuer`] to query the live active count.
    ///
    /// # Arguments
    /// * `issuer` - The address of the issuer to query
    ///
    /// # Returns
    /// The total number of engineer addresses (active + inactive) credentialed by this issuer
    pub fn get_engineer_count_by_issuer(env: Env, issuer: Address) -> u32 {
        Self::get_engineers_by_issuer(env, issuer).len()
    }

    /// Temporarily suspend an engineer's credential until `until_timestamp`.
    /// Only the original issuer may suspend.
    ///
    /// Emits `SUSP_ENG` (suspension) or `UNSUSP_E` (immediate lift) events.
    ///
    /// # Arguments
    /// * `engineer`        - Address of the engineer to suspend
    /// * `until_timestamp` - Unix timestamp at which the suspension lifts automatically
    /// * `reason`          - Short human-readable reason (stored in event, not on-chain state)
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if no record exists
    /// - [`ContractError::CredentialRevoked`] if the credential is already revoked
    /// - [`ContractError::InvalidSuspensionPeriod`] if `until_timestamp` ≤ now
    pub fn suspend_engineer(
        env: Env,
        engineer: Address,
        until_timestamp: u64,
        reason: soroban_sdk::String,
    ) {
        ensure_not_paused(&env);
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.issuer.require_auth();
        if !record.active {
            panic_with_error!(&env, ContractError::CredentialRevoked);
        }
        let now = env.ledger().timestamp();
        if until_timestamp <= now {
            panic_with_error!(&env, ContractError::InvalidSuspensionPeriod);
        }
        record.suspension_end_time = Some(until_timestamp);
        env.storage()
            .persistent()
            .extend_ttl(&engineer_key(&engineer), TTL_THRESHOLD, TTL_TARGET);
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);

        env.events().publish(
            (SUSPEND_TOPIC, engineer.clone()),
            (record.issuer.clone(), until_timestamp, reason, now),
        );
    }

    /// Check whether an engineer is currently suspended.
    ///
    /// # Returns
    /// `true` if the engineer exists and is within an active suspension window; `false` otherwise.
    pub fn is_credential_suspended(env: Env, engineer: Address) -> bool {
        match env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
        {
            Some(e) => is_suspended(&e, env.ledger().timestamp()),
            None => false,
        }
    }

    /// Get the total count of registered engineers.
    ///
    /// # Returns
    /// The total number of engineers that have been registered
    pub fn get_engineer_count(env: Env) -> u32 {
        env.storage().persistent().get(&ENGINEER_COUNT).unwrap_or(0)
    }

    /// Get the total count of registered engineers as u64.
    /// Governance and analytics view for the ENG_CNT counter.
    ///
    /// # Returns
    /// The total number of engineers that have been registered, as u64
    pub fn get_total_engineer_count(env: Env) -> u64 {
        let count: u32 = env.storage().persistent().get(&ENGINEER_COUNT).unwrap_or(0);
        count as u64
    }

    /// Admin-only function to revoke credentials for multiple engineers in a single call.
    /// Reduces operational overhead when a certification body is compromised.
    ///
    /// # Arguments
    /// * `admin` - The admin address that must match the stored admin
    /// * `engineers` - Vec of engineer addresses whose credentials should be revoked
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the admin
    /// - [`ContractError::BatchRevokeTooLarge`] if engineers.len() > MAX_BATCH_REVOKE (50)
    ///
    /// Engineers that are already revoked or not found are silently skipped.
    /// A `REV_CRED` event is emitted for each successfully revoked credential.
    pub fn batch_revoke_credentials(env: Env, admin: Address, engineers: Vec<Address>) {
        ensure_not_paused(&env);
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if stored_admin != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if engineers.len() > MAX_BATCH_REVOKE {
            panic_with_error!(&env, ContractError::BatchRevokeTooLarge);
        }
        let timestamp = env.ledger().timestamp();
        for engineer in engineers.iter() {
            if let Some(mut record) = env
                .storage()
                .persistent()
                .get::<_, Engineer>(&engineer_key(&engineer))
            {
                if record.active {
                    record.active = false;
                    extend_persistent_ttl(&env, &engineer_key(&engineer));
                    env.storage().persistent().extend_ttl(
                        &engineer_key(&engineer),
                        TTL_THRESHOLD,
                        TTL_TARGET,
                    );
                    env.storage()
                        .persistent()
                        .set(&engineer_key(&engineer), &record);
                    env.events().publish(
                        (REVOKE_TOPIC, engineer.clone()),
                        (
                            engineer.clone(),
                            record.credential_hash.clone(),
                            record.issuer.clone(),
                            timestamp,
                        ),
                    );
                }
            }
        }
    }

    /// Propose a WASM upgrade for the engineer registry contract.
    /// Must be followed by `execute_upgrade` after the timelock delay.
    ///
    /// # Arguments
    /// * `admin` - The admin address that must match the stored admin
    /// * `new_wasm_hash` - The hash of the new WASM to deploy
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the admin
    pub fn propose_upgrade(env: Env, admin: Address, new_wasm_hash: BytesN<32>) {
        ensure_not_paused(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if stored_admin != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }

        env.storage().instance().extend_ttl(DEFAULT_TTL_LEDGERS, DEFAULT_TTL_LEDGERS);

        let tl_key = upgrade_timelock_key();
        env.storage().persistent().set(
            &tl_key,
            &TimelockProposal {
                proposed_at: env.ledger().timestamp(),
                executed: false,
            },
        );
        extend_persistent_ttl(&env, &tl_key);
        env.storage()
            .persistent()
            .set(&symbol_short!("PEND_UPG"), &new_wasm_hash);
        extend_persistent_ttl(&env, &symbol_short!("PEND_UPG"));
        env.storage().persistent().extend_ttl(
            &symbol_short!("PEND_UPG"),
            TTL_THRESHOLD,
            TTL_TARGET,
        );

        env.events().publish(
            (symbol_short!("PROP_UPG"), admin.clone()),
            (new_wasm_hash, env.ledger().timestamp()),
        );
    }

    /// Execute a previously proposed WASM upgrade after the timelock delay has expired.
    ///
    /// # Arguments
    /// * `admin` - The admin address that must match the stored admin
    ///
    /// # Panics
    /// - [`ContractError::NotInitialized`] if the admin has not been initialized
    /// - [`ContractError::UnauthorizedAdmin`] if caller is not the admin
    /// - [`ContractError::ProposalNotFound`] if no upgrade was proposed or already executed
    /// - [`ContractError::TimelockNotExpired`] if the delay has not elapsed
    pub fn execute_upgrade(env: Env, admin: Address) {
        ensure_not_paused(&env);
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&admin_key())
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::NotInitialized));
        if stored_admin != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }

        require_upgrade_timelock_ready(&env);

        let new_wasm_hash: BytesN<32> = env
            .storage()
            .persistent()
            .get(&symbol_short!("PEND_UPG"))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::ProposalNotFound));
        env.storage()
            .persistent()
            .remove(&symbol_short!("PEND_UPG"));

        env.storage().instance().extend_ttl(DEFAULT_TTL_LEDGERS, DEFAULT_TTL_LEDGERS);

        env.events().publish(
            (symbol_short!("UPGRADE"), admin.clone()),
            new_wasm_hash.clone(),
        );
        env.events().publish(
            (symbol_short!("ADM_AUD"), symbol_short!("UPGRADE")),
            (admin, env.ledger().timestamp(), new_wasm_hash.clone()),
        );

        #[cfg(not(test))]
        {
            env.deployer().update_current_contract_wasm(new_wasm_hash);
        }
    }

    /// Update an engineer's reputation score. Callable by the lifecycle contract
    /// via cross-contract invocation.
    /// Reputation is clamped to 0–1000.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer
    /// * `delta` - Points to add (positive) or subtract (negative)
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    pub fn update_reputation(env: Env, engineer: Address, delta: i32) {
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        // Decay must be applied to the stored score before the delta, otherwise an
        // inactive engineer's lost reputation would reappear on the next update.
        let now = env.ledger().timestamp();
        let decayed = apply_reputation_decay(&record, now) as i64;
        let new_rep = decayed
            .saturating_add(delta as i64)
            .clamp(0, MAX_REPUTATION as i64) as u32;
        record.reputation_score = new_rep;
        record.last_active_at = now;
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);
        env.storage()
            .persistent()
            .extend_ttl(&engineer_key(&engineer), TTL_THRESHOLD, TTL_TARGET);
    }

    /// Admin-only: reward an engineer for high-quality work with a bounded bonus.
    ///
    /// The bonus is added to the engineer's decayed reputation and the result is
    /// capped at 1000. Quality bonuses are awarded on top of the per-submission
    /// increments applied by the lifecycle contract, so they are the mechanism for
    /// recognising outstanding work (e.g. a client sign-off) without unbounded growth.
    ///
    /// # Arguments
    /// * `admin` - Must match the stored admin
    /// * `engineer` - The engineer receiving the bonus
    /// * `bonus` - Points to award, between 1 and 50 inclusive
    ///
    /// # Panics
    /// - [`ContractError::Paused`] if the contract is paused
    /// - [`ContractError::UnauthorizedAdmin`] if `admin` is not the stored admin
    /// - [`ContractError::InvalidReputationBonus`] if `bonus` is 0 or above 50
    /// - [`ContractError::EngineerNotFound`] if no record exists for `engineer`
    pub fn award_quality_bonus(env: Env, admin: Address, engineer: Address, bonus: u32) {
        ensure_not_paused(&env);
        let stored_admin: Address = Self::get_admin(env.clone());
        if require_admin(&admin, &stored_admin).is_err() {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if bonus == 0 || bonus > MAX_QUALITY_BONUS {
            panic_with_error!(&env, ContractError::InvalidReputationBonus);
        }
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));

        let now = env.ledger().timestamp();
        let current = apply_reputation_decay(&record, now);
        let new_rep = current.saturating_add(bonus).min(MAX_REPUTATION);
        record.reputation_score = new_rep;
        record.last_active_at = now;
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);
        extend_persistent_ttl(&env, engineer_key(&engineer));

        env.events().publish(
            (symbol_short!("QUAL_BON"), engineer.clone()),
            (admin, bonus, new_rep, now),
        );
    }

    /// Get an engineer's current reputation score (range: 0–1000).
    ///
    /// Reputation is a weighted signal of an engineer's submission history and is used
    /// by the lifecycle contract to scale the collateral score increment:
    /// - `0` → 0.5× multiplier (new or penalised engineer)
    /// - `500` → 1.0× multiplier (neutral / default)
    /// - `1000` → 1.5× multiplier (highly reputable engineer)
    ///
    /// Returns `0` if the engineer record does not exist rather than panicking, so
    /// DeFi integrators can safely call this for any address.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer to query
    ///
    /// # Returns
    /// The engineer's reputation score in the range `[0, 1000]`, or `0` if not found
    pub fn get_reputation(env: Env, engineer: Address) -> u32 {
        env.storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .map(|e| {
                let now = env.ledger().timestamp();
                apply_reputation_decay(&e, now)
            })
            .unwrap_or(0)
    }

    /// Add a specialization to an engineer's profile.
    /// Only the engineer's original issuer can modify specializations.
    ///
    /// # Arguments
    /// * `issuer` - The issuer address (must match the engineer's original issuer)
    /// * `engineer` - The address of the engineer
    /// * `specialization` - The specialization symbol (must be a valid allowed value)
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    /// - [`ContractError::UntrustedIssuer`] if the issuer is not trusted
    /// - [`ContractError::UnauthorizedAdmin`] if the caller is not the engineer's original issuer
    /// - [`ContractError::InvalidSpecialization`] if the specialization is not in the allowed list
    /// - [`ContractError::SpecializationAlreadyExists`] if the engineer already has this specialization
    /// - [`ContractError::CredentialRevoked`] if the engineer's credential has been revoked
    pub fn add_specialization(
        env: Env,
        issuer: Address,
        engineer: Address,
        specialization: Symbol,
    ) {
        ensure_not_paused(&env);
        issuer.require_auth();
        if !env.storage().instance().has(&trusted_key(&issuer)) {
            panic_with_error!(&env, ContractError::UntrustedIssuer);
        }

        let allowed_specs: [Symbol; 8] = [
            symbol_short!("diesel_ge"),
            symbol_short!("wind_turb"),
            symbol_short!("solar_pnl"),
            symbol_short!("grid_infr"),
            symbol_short!("gas_turbn"),
            symbol_short!("hydroelec"),
            symbol_short!("batteryst"),
            symbol_short!("transform"),
        ];
        let mut found = false;
        for allowed in allowed_specs.iter() {
            if *allowed == specialization {
                found = true;
                break;
            }
        }
        if !found {
            panic_with_error!(&env, ContractError::InvalidSpecialization);
        }

        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));

        if record.issuer != issuer {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if !record.active {
            panic_with_error!(&env, ContractError::CredentialRevoked);
        }

        for spec in record.specializations.iter() {
            if spec == specialization {
                panic_with_error!(&env, ContractError::SpecializationAlreadyExists);
            }
        }

        record.specializations.push_back(specialization.clone());
        env.storage()
            .persistent()
            .set(&engineer_key(&engineer), &record);
        env.storage()
            .persistent()
            .extend_ttl(&engineer_key(&engineer), TTL_THRESHOLD, TTL_TARGET);

        env.events().publish(
            (symbol_short!("ADD_SPEC"), engineer.clone()),
            (specialization,),
        );
    }

    /// Remove a specialization from an engineer's profile.
    /// Only the engineer's original issuer can modify specializations.
    /// Silently succeeds if the specialization does not exist.
    ///
    /// # Arguments
    /// * `issuer` - The issuer address (must match the engineer's original issuer)
    /// * `engineer` - The address of the engineer
    /// * `specialization` - The specialization symbol to remove
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    /// - [`ContractError::UntrustedIssuer`] if the issuer is not trusted
    /// - [`ContractError::UnauthorizedAdmin`] if the caller is not the engineer's original issuer
    pub fn remove_specialization(
        env: Env,
        issuer: Address,
        engineer: Address,
        specialization: Symbol,
    ) {
        ensure_not_paused(&env);
        issuer.require_auth();
        if !env.storage().instance().has(&trusted_key(&issuer)) {
            panic_with_error!(&env, ContractError::UntrustedIssuer);
        }

        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));

        if record.issuer != issuer {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }

        let mut new_specs: Vec<Symbol> = Vec::new(&env);
        let mut found = false;
        for spec in record.specializations.iter() {
            if spec == specialization {
                found = true;
            } else {
                new_specs.push_back(spec);
            }
        }

        if found {
            record.specializations = new_specs;
            env.storage()
                .persistent()
                .set(&engineer_key(&engineer), &record);
            env.storage()
                .persistent()
                .extend_ttl(&engineer_key(&engineer), TTL_THRESHOLD, TTL_TARGET);

            env.events().publish(
                (symbol_short!("RM_SPEC"), engineer.clone()),
                (specialization,),
            );
        }
    }

    /// Get the list of specializations for an engineer.
    /// Returns an empty Vec if the engineer has no specializations.
    ///
    /// # Arguments
    /// * `engineer` - The address of the engineer
    ///
    /// # Returns
    /// A Vec of specialization symbols
    ///
    /// # Panics
    /// - [`ContractError::EngineerNotFound`] if the engineer record does not exist
    pub fn get_specializations(env: Env, engineer: Address) -> Vec<Symbol> {
        env.storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound))
            .specializations
    }

    pub fn set_engineer_service_area(env: Env, engineer: Address, regions: Vec<Region>) {
        ensure_not_paused(&env);
        engineer.require_auth();
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.service_regions = regions;
        env.storage().persistent().set(&engineer_key(&engineer), &record);
        extend_persistent_ttl(&env, &engineer_key(&engineer));
        env.events().publish(
            (symbol_short!("SVC_AREA"), engineer.clone()),
            (engineer.clone(), record.service_regions.clone()),
        );
    }

    pub fn get_engineers_for_region(env: Env, region: Region) -> Vec<Address> {
        let mut result = Vec::new(&env);
        let engineers: Vec<Address> = env
            .storage()
            .persistent()
            .get(&ENGINEER_LIST)
            .unwrap_or(Vec::new(&env));
        for engineer in engineers.iter() {
            if let Some(record) = env
                .storage()
                .persistent()
                .get::<_, Engineer>(&engineer_key(&engineer))
            {
                if record.active && record.service_regions.contains(region) {
                    result.push_back(engineer);
                }
            }
        }
        result
    }

    /// Publish an engineer's availability for emergency on-call coverage.
    pub fn schedule_on_call(
        env: Env,
        engineer: Address,
        region: Region,
        starts_at: u64,
        ends_at: u64,
    ) -> u64 {
        ensure_not_paused(&env);
        engineer.require_auth();
        if ends_at <= starts_at {
            panic_with_error!(&env, ContractError::InvalidOnCallSchedule);
        }
        let engineer_record = env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        if !engineer_record.active {
            panic_with_error!(&env, ContractError::CredentialRevoked);
        }

        let schedule_id: u64 = env
            .storage()
            .persistent()
            .get(&NEXT_ON_CALL_ID_KEY)
            .unwrap_or(0);
        env.storage()
            .persistent()
            .set(&NEXT_ON_CALL_ID_KEY, &schedule_id.saturating_add(1));
        extend_persistent_ttl(&env, &NEXT_ON_CALL_ID_KEY);

        let key = (ON_CALL_KEY, region);
        let mut schedules: Vec<OnCallSchedule> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        schedules.push_back(OnCallSchedule {
            schedule_id,
            engineer: engineer.clone(),
            region,
            starts_at,
            ends_at,
            active: true,
        });
        env.storage().persistent().set(&key, &schedules);
        extend_persistent_ttl(&env, &key);
        env.events().publish(
            (symbol_short!("ON_CALL"), engineer),
            (schedule_id, region, starts_at, ends_at),
        );
        schedule_id
    }

    /// Remove an engineer's on-call assignment before its scheduled end.
    pub fn cancel_on_call(env: Env, engineer: Address, region: Region, schedule_id: u64) {
        ensure_not_paused(&env);
        engineer.require_auth();
        let key = (ON_CALL_KEY, region);
        let mut schedules: Vec<OnCallSchedule> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::OnCallScheduleNotFound));
        for i in 0..schedules.len() {
            let mut schedule = match schedules.get(i) {
                Some(schedule) => schedule,
                None => panic_with_error!(&env, ContractError::OnCallScheduleNotFound),
            };
            if schedule.schedule_id == schedule_id && schedule.engineer == engineer {
                schedule.active = false;
                schedules.set(i, schedule);
                env.storage().persistent().set(&key, &schedules);
                extend_persistent_ttl(&env, &key);
                env.events().publish(
                    (symbol_short!("CNCL_CALL"), engineer),
                    (schedule_id, region),
                );
                return;
            }
        }
        panic_with_error!(&env, ContractError::OnCallScheduleNotFound);
    }

    /// Return active on-call schedules for a region at a timestamp.
    pub fn get_on_call_schedules(
        env: Env,
        region: Region,
        at: u64,
    ) -> Vec<OnCallSchedule> {
        let schedules: Vec<OnCallSchedule> = env
            .storage()
            .persistent()
            .get(&(ON_CALL_KEY, region))
            .unwrap_or_else(|| Vec::new(&env));
        let mut active = Vec::new(&env);
        for schedule in schedules.iter() {
            if schedule.active && schedule.starts_at <= at && at < schedule.ends_at {
                active.push_back(schedule);
            }
        }
        active
    }

    /// Return the engineer addresses currently assigned to on-call coverage.
    pub fn get_on_call_engineers(env: Env, region: Region, at: u64) -> Vec<Address> {
        let schedules = Self::get_on_call_schedules(env.clone(), region, at);
        let mut engineers = Vec::new(&env);
        for schedule in schedules.iter() {
            if !engineers.contains(schedule.engineer.clone()) {
                engineers.push_back(schedule.engineer);
            }
        }
        engineers
    }

    /// Declare an engineer's available work window.
    pub fn set_availability(
        env: Env,
        engineer: Address,
        starts_at: u64,
        ends_at: u64,
        max_assignments: u32,
    ) {
        ensure_not_paused(&env);
        engineer.require_auth();
        if ends_at <= starts_at || max_assignments == 0 {
            panic_with_error!(&env, ContractError::InvalidWorkWindow);
        }
        let key = (AVAILABILITY_KEY, engineer.clone());
        env.storage().persistent().set(
            &key,
            &AvailabilityWindow {
                starts_at,
                ends_at,
                max_assignments,
            },
        );
        extend_persistent_ttl(&env, &key);
        env.events().publish(
            (AVAILABILITY_SET_TOPIC, engineer.clone()),
            (engineer, starts_at, ends_at, max_assignments),
        );
    }

    /// Assign work only when the engineer has declared availability and
    /// capacity for the complete task window.
    pub fn assign_task(
        env: Env,
        admin: Address,
        engineer: Address,
        task_type: Symbol,
        starts_at: u64,
        ends_at: u64,
    ) -> u64 {
        ensure_not_paused(&env);
        admin.require_auth();
        if Self::get_admin(env.clone()) != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if ends_at <= starts_at {
            panic_with_error!(&env, ContractError::InvalidWorkWindow);
        }
        let record = env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        if !record.active {
            panic_with_error!(&env, ContractError::CredentialRevoked);
        }
        let availability: AvailabilityWindow = env
            .storage()
            .persistent()
            .get(&(AVAILABILITY_KEY, engineer.clone()))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerUnavailable));
        if starts_at < availability.starts_at || ends_at > availability.ends_at {
            panic_with_error!(&env, ContractError::EngineerUnavailable);
        }

        let key = (WORKLOAD_KEY, engineer.clone());
        let mut assignments: Vec<WorkAssignment> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| Vec::new(&env));
        let mut overlapping = 0u32;
        for assignment in assignments.iter() {
            if assignment.status != AssignmentStatus::Completed
                && assignment.status != AssignmentStatus::Cancelled
                && assignment.starts_at < ends_at
                && starts_at < assignment.ends_at
            {
                overlapping = overlapping.saturating_add(1);
            }
        }
        if overlapping >= availability.max_assignments {
            panic_with_error!(&env, ContractError::EngineerUnavailable);
        }

        let assignment_id: u64 = env
            .storage()
            .persistent()
            .get(&NEXT_ASSIGNMENT_ID_KEY)
            .unwrap_or(0);
        env.storage()
            .persistent()
            .set(&NEXT_ASSIGNMENT_ID_KEY, &assignment_id.saturating_add(1));
        extend_persistent_ttl(&env, &NEXT_ASSIGNMENT_ID_KEY);
        assignments.push_back(WorkAssignment {
            assignment_id,
            engineer: engineer.clone(),
            task_type,
            starts_at,
            ends_at,
            status: AssignmentStatus::Assigned,
        });
        env.storage().persistent().set(&key, &assignments);
        extend_persistent_ttl(&env, &key);
        assignment_id
    }

    /// Update the lifecycle status of an assignment.
    pub fn update_assignment_status(
        env: Env,
        engineer: Address,
        assignment_id: u64,
        status: AssignmentStatus,
    ) {
        ensure_not_paused(&env);
        engineer.require_auth();
        let key = (WORKLOAD_KEY, engineer.clone());
        let mut assignments: Vec<WorkAssignment> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::WorkAssignmentNotFound));
        for i in 0..assignments.len() {
            let mut assignment = match assignments.get(i) {
                Some(assignment) => assignment,
                None => panic_with_error!(&env, ContractError::WorkAssignmentNotFound),
            };
            if assignment.assignment_id == assignment_id {
                assignment.status = status;
                assignments.set(i, assignment);
                env.storage().persistent().set(&key, &assignments);
                extend_persistent_ttl(&env, &key);
                return;
            }
        }
        panic_with_error!(&env, ContractError::WorkAssignmentNotFound);
    }

    /// Return all assignments recorded for an engineer.
    pub fn get_engineer_workload(env: Env, engineer: Address) -> Vec<WorkAssignment> {
        env.storage()
            .persistent()
            .get(&(WORKLOAD_KEY, engineer))
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn set_ce_requirement(
        env: Env,
        admin: Address,
        specialization: Symbol,
        hours: u32,
        frequency_secs: u64,
    ) {
        ensure_not_paused(&env);
        admin.require_auth();
        if Self::get_admin(env.clone()) != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if hours == 0 || frequency_secs == 0 {
            panic_with_error!(&env, ContractError::InvalidValidityPeriod);
        }
        env.storage()
            .persistent()
            .set(&(CE_REQUIREMENT_KEY, specialization.clone()), &(hours, frequency_secs));
        extend_persistent_ttl(&env, &(CE_REQUIREMENT_KEY, specialization.clone()));
        env.events().publish(
            (symbol_short!("CE_RQSET"), specialization),
            (hours, frequency_secs),
        );
    }

    pub fn register_ce_completion(
        env: Env,
        admin: Address,
        engineer: Address,
        completion: ContinuingEducation,
    ) {
        ensure_not_paused(&env);
        admin.require_auth();
        if Self::get_admin(env.clone()) != admin {
            panic_with_error!(&env, ContractError::UnauthorizedAdmin);
        }
        if env
            .storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .is_none()
        {
            panic_with_error!(&env, ContractError::EngineerNotFound);
        }
        let key = (CE_KEY, engineer.clone());
        let mut records: Vec<ContinuingEducation> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        let event_data = (
            completion.hours,
            completion.completed_at,
            completion.topic.clone(),
        );
        records.push_back(completion);
        env.storage().persistent().set(&key, &records);
        extend_persistent_ttl(&env, &key);
        env.events()
            .publish((symbol_short!("CE_REG"), engineer), event_data);
    }

    pub fn verify_engineer_ce_compliance(env: Env, engineer: Address) -> bool {
        let record: Engineer = match env
            .storage()
            .persistent()
            .get(&engineer_key(&engineer))
        {
            Some(record) => record,
            None => return false,
        };
        let now = env.ledger().timestamp();
        let completions: Vec<ContinuingEducation> = env
            .storage()
            .persistent()
            .get(&(CE_KEY, engineer))
            .unwrap_or(Vec::new(&env));
        for specialization in record.specializations.iter() {
            let (required_hours, frequency): (u32, u64) = match env
                .storage()
                .persistent()
                .get(&(CE_REQUIREMENT_KEY, specialization.clone()))
            {
                Some(value) => value,
                None => continue,
            };
            let cutoff = now.saturating_sub(frequency);
            let mut hours = 0u32;
            for completion in completions.iter() {
                if completion.topic == specialization && completion.completed_at >= cutoff {
                    hours = hours.saturating_add(completion.hours);
                }
            }
            if hours < required_hours {
                return false;
            }
        }
        true
    }

    pub fn start_apprenticeship(
        env: Env,
        apprentice: Address,
        mentor: Address,
        hours_required: u32,
    ) {
        ensure_not_paused(&env);
        mentor.require_auth();
        if hours_required == 0 {
            panic_with_error!(&env, ContractError::InvalidApprenticeship);
        }
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&apprentice))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.tier = EngineerTier::Apprentice;
        env.storage().persistent().set(&engineer_key(&apprentice), &record);
        extend_persistent_ttl(&env, &engineer_key(&apprentice));
        let key = (APP_KEY, apprentice.clone());
        env.storage().persistent().set(
            &key,
            &Apprenticeship {
                mentor,
                hours_required,
                hours_completed: 0,
                approved: false,
            },
        );
        extend_persistent_ttl(&env, &key);
        env.events().publish(
            (symbol_short!("MNT_START"), apprentice.clone()),
            (env.ledger().timestamp(), hours_required),
        );
    }

    pub fn record_apprenticeship_hours(env: Env, apprentice: Address, hours: u32) {
        ensure_not_paused(&env);
        let key = (APP_KEY, apprentice.clone());
        let mut apprenticeship: Apprenticeship = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        apprenticeship.mentor.require_auth();
        apprenticeship.hours_completed = apprenticeship
            .hours_completed
            .saturating_add(hours)
            .min(apprenticeship.hours_required);
        env.storage().persistent().set(&key, &apprenticeship);
        extend_persistent_ttl(&env, &key);
        env.events().publish(
            (symbol_short!("MNT_HOURS"), apprentice.clone()),
            (hours, apprenticeship.hours_completed),
        );
    }

    pub fn complete_apprenticeship(env: Env, apprentice: Address) {
        ensure_not_paused(&env);
        let key = (APP_KEY, apprentice.clone());
        let apprenticeship: Apprenticeship = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        apprenticeship.mentor.require_auth();
        if apprenticeship.hours_completed < apprenticeship.hours_required {
            panic_with_error!(&env, ContractError::ApprenticeshipNotComplete);
        }
        let mut record: Engineer = env
            .storage()
            .persistent()
            .get(&engineer_key(&apprentice))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound));
        record.tier = EngineerTier::Full;
        env.storage().persistent().set(&engineer_key(&apprentice), &record);
        env.storage().persistent().remove(&key);
        extend_persistent_ttl(&env, &engineer_key(&apprentice));
        env.events().publish(
            (symbol_short!("MNT_DONE"), apprentice.clone()),
            env.ledger().timestamp(),
        );
    }

    /// Return the active mentorship agreement for an apprentice.
    ///
    /// The agreement is removed after `complete_apprenticeship` succeeds.
    pub fn get_apprenticeship(env: Env, apprentice: Address) -> Option<Apprenticeship> {
        env.storage()
            .persistent()
            .get(&(APP_KEY, apprentice))
    }

    pub fn get_engineer_tier(env: Env, engineer: Address) -> EngineerTier {
        env.storage()
            .persistent()
            .get::<_, Engineer>(&engineer_key(&engineer))
            .unwrap_or_else(|| panic_with_error!(&env, ContractError::EngineerNotFound))
            .tier
    }

    pub fn register_engineer_interests(
        env: Env,
        engineer: Address,
        asset_ids: Vec<u64>,
    ) {
        ensure_not_paused(&env);
        let admin = Self::get_admin(env.clone());
        admin.require_auth();
        let key = (INTEREST_KEY, engineer.clone());
        env.storage().persistent().set(&key, &asset_ids);
        extend_persistent_ttl(&env, &key);
        let history_key = (CONFLICT_HISTORY_KEY, engineer);
        let mut history: Vec<ConflictRecord> = env
            .storage()
            .persistent()
            .get(&history_key)
            .unwrap_or(Vec::new(&env));
        for asset_id in asset_ids.iter() {
            history.push_back(ConflictRecord {
                asset_id,
                overridden: false,
                timestamp: env.ledger().timestamp(),
            });
        }
        env.storage().persistent().set(&history_key, &history);
        extend_persistent_ttl(&env, &history_key);
    }

    pub fn approve_conflict_override(env: Env, engineer: Address, asset_id: u64) {
        ensure_not_paused(&env);
        let admin = Self::get_admin(env.clone());
        admin.require_auth();
        let key = (CONFLICT_OVERRIDE_KEY, engineer.clone(), asset_id);
        env.storage().persistent().set(&key, &true);
        extend_persistent_ttl(&env, &key);
        let history_key = (CONFLICT_HISTORY_KEY, engineer.clone());
        if let Some(mut history) = env
            .storage()
            .persistent()
            .get::<_, Vec<ConflictRecord>>(&history_key)
        {
            for index in 0..history.len() {
                if let Some(mut record) = history.get(index) {
                    if record.asset_id == asset_id {
                        record.overridden = true;
                        history.set(index, record);
                    }
                }
            }
            env.storage().persistent().set(&history_key, &history);
            extend_persistent_ttl(&env, &history_key);
        }
        env.events().publish(
            (symbol_short!("COI_OVR"), engineer),
            (asset_id, env.ledger().timestamp()),
        );
    }

    pub fn check_conflict_of_interest(env: Env, engineer: Address, asset_id: u64) -> bool {
        let interests: Vec<u64> = env
            .storage()
            .persistent()
            .get(&(INTEREST_KEY, engineer.clone()))
            .unwrap_or(Vec::new(&env));
        interests.contains(asset_id)
            && !env
                .storage()
                .persistent()
                .get::<_, bool>(&(CONFLICT_OVERRIDE_KEY, engineer, asset_id))
                .unwrap_or(false)
    }

    pub fn get_conflict_history(env: Env, engineer: Address) -> Vec<ConflictRecord> {
        env.storage()
            .persistent()
            .get(&(CONFLICT_HISTORY_KEY, engineer))
            .unwrap_or(Vec::new(&env))
    }
}

#[cfg(test)]
mod reputation_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{
        testutils::storage::Instance,
        testutils::storage::Persistent,
        testutils::Address as _,
        testutils::{Events, Ledger},
        BytesN, Env, IntoVal, Symbol,
    };

    mod ttl_tests;

    fn setup<'a>(env: &'a Env) -> (EngineerRegistryClient<'a>, Address) {
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(env, &contract_id);
        let admin = Address::generate(env);
        client.initialize_admin(&admin, &admin);
        (client, admin)
    }

    #[test]
    fn test_initialize_admin_called_twice_panics() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.initialize_admin(&admin, &admin);
        // Second call must fail with AdminAlreadyInitialized
        let result = client.try_initialize_admin(&admin, &admin);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::AdminAlreadyInitialized as u32,
            ))),
        );
    }

    #[test]
    fn test_register_verify_revoke() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);

        client.revoke_credential(&engineer);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) != CredentialStatus::Valid);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        client.revoke_credential(&engineer);
        assert_ne!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_verify_engineer_false_after_revoke() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[9u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Sanity: engineer is initially verified
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);

        // Revoke credentials and verify immediately returns false
        client.revoke_credential(&engineer);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) != CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Revoke credentials and verify immediately returns false
        client.revoke_credential(&engineer);
        assert_ne!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_register_engineer_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        let validity_period: u64 = 31_536_000;

        client.add_trusted_issuer(&admin, &issuer);
        let issued_at = env.ledger().timestamp();
        client.register_engineer(&engineer, &hash, &issuer, &validity_period, &None);

        // ISS_ADD event fires first, REG_ENG is the second event
        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();

        use soroban_sdk::TryIntoVal;
        let reg_topic = symbol_short!("REG_ENG");
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, reg_topic);

        let (emitted_engineer, emitted_hash, emitted_issuer, emitted_timestamp): (
            Address,
            BytesN<32>,
            Address,
            u64,
        ) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_engineer, engineer);
        assert_eq!(emitted_hash, hash);
        assert_eq!(emitted_issuer, issuer);
        assert_eq!(emitted_timestamp, issued_at);
    }

    #[test]
    fn test_revoke_credential_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let revoked_at = env.ledger().timestamp();
        client.revoke_credential(&issuer, &engineer);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();

        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("REV_CRED"));

        let (emitted_engineer, emitted_hash, emitted_revoked_by, emitted_timestamp): (
            Address,
            BytesN<32>,
            Address,
            u64,
        ) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_engineer, engineer);
        assert_eq!(emitted_hash, hash);
        assert_eq!(emitted_revoked_by, issuer);
        assert_eq!(emitted_timestamp, revoked_at);
    }

    #[test]
    fn test_propose_revoke_credential_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let proposed_at = env.ledger().timestamp();
        client.propose_revoke_credential(&engineer);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();

        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, REVOKE_PROPOSED_TOPIC);
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t1, engineer);

        let (emitted_issuer, emitted_engineer, emitted_timestamp): (Address, Address, u64) =
            data.try_into_val(&env).unwrap();
        assert_eq!(emitted_issuer, issuer);
        assert_eq!(emitted_engineer, engineer);
        assert_eq!(emitted_timestamp, proposed_at);
    }

    #[test]
    fn test_revoke_already_revoked_returns_structured_error() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&issuer, &engineer);

        let result = client.try_revoke_credential(&issuer, &engineer);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::CredentialAlreadyRevoked as u32
            )))
        );
    }

    #[test]
    fn test_revoke_credential_by_admin_succeeds() {
        // Issue #1074: the contract admin must be able to revoke a credential
        // even if they are not the issuer who registered it.
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.revoke_credential(&admin, &engineer);

        assert_eq!(
            client.verify_engineer(&engineer),
            CredentialStatus::Revoked
        );
    }

    #[test]
    fn test_revoke_credential_by_unrelated_caller_rejected() {
        // Issue #1074: an address that is neither the original issuer nor the
        // contract admin must not be able to revoke another engineer's credential.
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let stranger = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let result = client.try_revoke_credential(&stranger, &engineer);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedRevoker as u32
            )))
        );
    }

    #[test]
    fn test_initialize_admin_double_call_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.initialize_admin(&admin, &admin);

        // Second call should fail with structured error
        let result = client.try_initialize_admin(&admin, &admin);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::AdminAlreadyInitialized as u32,
            ))),
        );
    }

    #[test]
    fn test_initialize_admin_requires_auth() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        // This should succeed because we mock all auths
        client.initialize_admin(&admin, &admin);

        // Verify admin was set
        assert_eq!(client.get_admin(), admin);
    }

    #[test]
    fn test_initialize_admin_extends_instance_ttl() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        client.initialize_admin(&admin, &admin);

        let ttl = env.as_contract(&contract_id, || env.storage().instance().get_ttl());
        assert!(
            ttl > 0,
            "Instance TTL should be extended after initialize_admin"
        );
    }

    #[test]
    fn test_register_zero_hash_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let zero_hash = BytesN::from_array(&env, &[0u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let result =
            client.try_register_engineer(&engineer, &zero_hash, &issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidCredentialHash as u32,
            ))),
        );
    }

    #[test]
    fn test_ttl_extended_on_registration() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage().persistent().get_ttl(&engineer_key(&engineer))
        });
        assert!(ttl > 0, "Engineer TTL should be extended");
    }

    /// Issue #838: every write must extend the relevant persistent entry's TTL
    /// to at least `TTL_THRESHOLD`. Verify the engineer entry after `register_engineer`.
    #[test]
    fn test_register_engineer_ttl_at_least_threshold() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage().persistent().get_ttl(&engineer_key(&engineer))
        });
        assert!(
            ttl >= TTL_THRESHOLD,
            "engineer entry TTL ({}) must be >= TTL_THRESHOLD ({}) after register_engineer",
            ttl,
            TTL_THRESHOLD
        );
    }

    #[test]
    fn test_issuer_engineers_ttl_extended_on_registration() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage()
                .persistent()
                .get_ttl(&issuer_engineers_key(&issuer))
        });
        assert!(ttl > 0, "Issuer engineers TTL should be extended");
    }

    #[test]
    fn test_ttl_extended_on_revoke() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&engineer);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage().persistent().get_ttl(&engineer_key(&engineer))
        });
        assert!(ttl > 0, "Engineer TTL should be extended after revoke");
    }

    #[test]
    fn test_admin_can_propose_upgrade() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_wasm_hash = BytesN::from_array(&env, &[0xabu8; 32]);
        // propose_upgrade should succeed for admin without UnauthorizedAdmin error
        let result = client.try_propose_upgrade(&admin, &new_wasm_hash);
        assert!(
            result
                != Err(Ok(soroban_sdk::Error::from_contract_error(
                    ContractError::UnauthorizedAdmin as u32
                )))
        );
    }

    #[test]
    fn test_non_admin_cannot_propose_upgrade() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let outsider = Address::generate(&env);
        let new_wasm_hash = BytesN::from_array(&env, &[0xabu8; 32]);

        let result = client.try_propose_upgrade(&outsider, &new_wasm_hash);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedAdmin as u32,
            ))),
        );
    }

    #[test]
    fn test_upgrade_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_wasm_hash = BytesN::from_array(&env, &[0xabu8; 32]);
        client.propose_upgrade(&admin, &new_wasm_hash);

        // Advance past timelock delay (48 hours)
        let base = env.ledger().timestamp();
        env.ledger().set_timestamp(base + TIMELOCK_DELAY_SECS + 1);

        client.execute_upgrade(&admin);

        let events = env.events().all();
        // Find the UPGRADE event
        use soroban_sdk::TryIntoVal;
        let upgrade_event = events.iter().find(|(_, topics, _)| {
            if let Some(val) = topics.get(0) {
                if let Ok(s) = TryIntoVal::<_, Symbol>::try_into_val(&val, &env) {
                    return s == symbol_short!("UPGRADE");
                }
            }
            false
        });
        assert!(upgrade_event.is_some(), "UPGRADE event must be emitted");
        let (_, _, data) = upgrade_event.unwrap();
        let emitted_hash: BytesN<32> = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_hash, new_wasm_hash);
    }

    // --- get_engineers_by_issuer tests ---

    #[test]
    fn test_propose_and_accept_admin_transfer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);
        client.accept_admin();

        assert_eq!(client.get_admin(), new_admin);
    }

    #[test]
    fn test_pending_admin_key_cleared_after_accept() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);
        client.accept_admin();

        let contract_id = client.address.clone();
        env.as_contract(&contract_id, || {
            assert!(!env.storage().instance().has(&pending_admin_key()));
        });
    }

    #[test]
    fn test_non_admin_cannot_propose_admin() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let outsider = Address::generate(&env);
        let new_admin = Address::generate(&env);

        let result = client.try_propose_admin(&outsider, &new_admin);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedAdmin as u32,
            ))),
        );
    }

    #[test]
    fn test_wrong_address_cannot_accept_admin() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        let impostor = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);

        use soroban_sdk::IntoVal;
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &impostor,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "accept_admin",
                args: ().into_val(&env),
                sub_invokes: &[],
            },
        }]);

        let result = client.try_accept_admin();
        assert!(result.is_err());
        assert_eq!(client.get_admin(), admin);
    }

    // --- get_engineers_by_issuer tests (original) ---

    #[test]
    fn test_get_engineers_by_issuer_empty() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let issuer = Address::generate(&env);
        let result = client.get_engineers_by_issuer(&issuer);
        assert_eq!(result.len(), 0);
    }

    #[test]
    fn test_get_engineers_by_issuer_single() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let list = client.get_engineers_by_issuer(&issuer);
        assert_eq!(list.len(), 1);
        assert_eq!(list.get(0).unwrap(), engineer);
    }

    #[test]
    fn test_get_engineers_by_issuer_multiple() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        let e3 = Address::generate(&env);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e3,
            &BytesN::from_array(&env, &[3u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        let list = client.get_engineers_by_issuer(&issuer);
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn test_get_engineers_by_issuer_isolated_per_issuer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer_a = Address::generate(&env);
        let issuer_b = Address::generate(&env);
        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);

        client.add_trusted_issuer(&admin, &issuer_a);
        client.add_trusted_issuer(&admin, &issuer_b);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer_a,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer_b,
            &31_536_000,
            &None,
        );

        assert_eq!(client.get_engineers_by_issuer(&issuer_a).len(), 1);
        assert_eq!(client.get_engineers_by_issuer(&issuer_b).len(), 1);
        assert_eq!(
            client.get_engineers_by_issuer(&issuer_a).get(0).unwrap(),
            e1
        );
        assert_eq!(
            client.get_engineers_by_issuer(&issuer_b).get(0).unwrap(),
            e2
        );
    }

    #[test]
    fn test_get_engineer_count_by_issuer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);

        // Empty issuer
        assert_eq!(client.get_engineer_count_by_issuer(&issuer), 0);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        assert_eq!(client.get_engineer_count_by_issuer(&issuer), 1);

        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        assert_eq!(client.get_engineer_count_by_issuer(&issuer), 2);
    }

    #[test]
    fn test_pause_and_unpause_in_engineer_registry() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.pause(&admin);
        let result = client.try_register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            ))),
        );

        client.unpause(&admin);
        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_pause_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        client.pause(&admin);

        let events = env.events().all();
        assert!(events.len() >= 1);
        let (_, topics, data) = events.get(0).unwrap();
        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("PAUSED"));
        let (emitted_admin,): (Address,) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_admin, admin);
    }

    #[test]
    fn test_unpause_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        client.pause(&admin);
        client.unpause(&admin);

        let events = env.events().all();
        assert!(events.len() >= 1);
        let (_, topics, data) = events.get(0).unwrap();
        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("UNPAUSED"));
        let (emitted_admin,): (Address,) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_admin, admin);
    }

    #[test]
    fn test_register_engineer_untrusted_issuer_returns_error() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let engineer = Address::generate(&env);
        let untrusted_issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        let result =
            client.try_register_engineer(&engineer, &hash, &untrusted_issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UntrustedIssuer as u32,
            ))),
        );
    }

    #[test]
    fn test_expired_credential_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        // validity_period of 86_400 seconds (minimum)
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Advance ledger past expiry
        env.ledger()
            .with_mut(|li| li.timestamp = li.timestamp + 86_401);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) != CredentialStatus::Valid);
        assert_ne!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_credential_valid_before_expiry() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);

        // Advance to just before expiry
        env.ledger()
            .with_mut(|li| li.timestamp = li.timestamp + 86_399);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_expires_at_stored_correctly() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        let validity_period: u64 = 86_400;

        client.add_trusted_issuer(&admin, &issuer);
        let issued_at = env.ledger().timestamp();
        client.register_engineer(&engineer, &hash, &issuer, &validity_period, &None);

        let record = client.get_engineer(&engineer);
        assert_eq!(record.issued_at, issued_at);
        assert_eq!(record.expires_at, issued_at + validity_period);
    }

    // --- Issue #141: get_engineer structured error ---

    #[test]
    fn test_get_engineer_unknown_returns_structured_error() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let unknown = Address::generate(&env);
        let result = client.try_get_engineer(&unknown);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerNotFound as u32,
            ))),
        );
    }

    // --- Issue #142: get_admin structured error before initialization ---

    #[test]
    fn test_get_admin_before_init_returns_structured_error() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let result = client.try_get_admin();
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::NotInitialized as u32,
            ))),
        );
    }

    // --- Issue #143: revoke_credential extends TTL before write ---

    #[test]
    fn test_revoke_credential_ttl_extended_before_write() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.revoke_credential(&engineer);

        // After revocation the entry must still be accessible and marked inactive
        let record = client.get_engineer(&engineer);
        assert!(!record.active);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage().persistent().get_ttl(&engineer_key(&engineer))
        });
        assert!(ttl > 0, "TTL must be extended after revocation");
    }

    // --- Issue #370: renew_credential rejects new_validity_period = 0 ---

    #[test]
    fn test_renew_credential_zero_validity_period_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        let result = client.try_renew_credential(&engineer, &0);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidValidityPeriod as u32,
            ))),
        );
    }

    // --- Issue #369: register_engineer rejects validity_period = 0 ---

    #[test]
    fn test_register_engineer_zero_validity_period_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.add_trusted_issuer(&admin, &issuer);
        let result = client.try_register_engineer(&engineer, &hash, &issuer, &0, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidValidityPeriod as u32,
            ))),
        );
    }
    #[test]
    fn test_add_trusted_issuer_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let events = env.events().all();
        assert!(events.len() >= 1);

        let (_, topics, data) = events.get(0).unwrap();

        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("ISS_ADD"));
        assert_eq!(t1, admin);

        let (emitted_issuer,): (Address,) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_issuer, issuer);
    }

    #[test]
    fn test_add_trusted_issuer_emits_admin_audit_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let timestamp = env.ledger().timestamp();
        client.add_trusted_issuer(&admin, &issuer);

        use soroban_sdk::TryIntoVal;
        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Symbol = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("ADM_AUD"));
        assert_eq!(t1, symbol_short!("ISS_ADD"));

        let (emitted_admin, emitted_timestamp, emitted_issuer): (Address, u64, Address) =
            data.try_into_val(&env).unwrap();
        assert_eq!(emitted_admin, admin);
        assert_eq!(emitted_timestamp, timestamp);
        assert_eq!(emitted_issuer, issuer);
    }

    #[test]
    #[ignore = "pre-existing test failure: events not captured correctly"]
    fn test_add_trusted_issuer_no_duplicate_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        // Adding the same issuer again should not emit a second ISS_ADD event
        client.add_trusted_issuer(&admin, &issuer);

        let events = env.events().all();
        use soroban_sdk::TryIntoVal;
        let iss_add_count = events
            .iter()
            .filter(|(_, topics, _)| {
                topics
                    .get(0)
                    .and_then(|v| TryIntoVal::<_, Symbol>::try_into_val(&v, &env).ok())
                    .map(|s| s == symbol_short!("ISS_ADD"))
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(iss_add_count, 1, "ISS_ADD should only be emitted once");
    }

    // --- Issue #386: add_trusted_issuer and remove_trusted_issuer extend instance TTL ---

    #[test]
    fn test_add_trusted_issuer_extends_instance_ttl() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let ttl = env.as_contract(&client.address, || env.storage().instance().get_ttl());
        assert!(
            ttl > 0,
            "instance TTL must be extended after add_trusted_issuer"
        );
    }

    #[test]
    fn test_remove_trusted_issuer_extends_instance_ttl() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        client.remove_trusted_issuer(&admin, &issuer);

        let ttl = env.as_contract(&client.address, || env.storage().instance().get_ttl());
        assert!(
            ttl > 0,
            "instance TTL must be extended after remove_trusted_issuer"
        );
    }

    #[test]
    fn test_pause_affects_all_state_changes() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.pause(&admin);

        // Read-only access should still work while paused
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
        let fetched_engineer = client.get_engineer(&engineer);
        assert_eq!(fetched_engineer.address, engineer);
        assert!(fetched_engineer.active);
        assert!(client.try_get_engineer(&engineer).is_ok());

        // register_engineer
        assert_eq!(
            client.try_register_engineer(&Address::generate(&env), &hash, &issuer, &100, &None),
            client.try_register_engineer(
                &Address::generate(&env),
                &hash,
                &issuer,
                &100,
                &None,
                &None
            ),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );

        // revoke_credential
        assert_eq!(
            client.try_revoke_credential(&engineer),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );

        // add_trusted_issuer
        assert_eq!(
            client.try_add_trusted_issuer(&admin, &Address::generate(&env)),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );

        // remove_trusted_issuer
        assert_eq!(
            client.try_remove_trusted_issuer(&admin, &issuer),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );

        // propose_upgrade
        assert_eq!(
            client.try_propose_upgrade(&admin, &BytesN::from_array(&env, &[0u8; 32])),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );

        // renew_credential
        assert_eq!(
            client.try_renew_credential(&engineer, &31_536_000),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );
    }

    // --- renew_credential tests ---

    #[test]
    fn test_renew_credential_extends_expiry() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let before = client.get_engineer(&engineer).expires_at;
        client.renew_credential(&engineer, &86_400);
        let after = client.get_engineer(&engineer).expires_at;

        assert_eq!(after, before + 86_400);
    }

    #[test]
    fn test_renew_credential_from_now_when_expired() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);

        // Advance past original expiry
        env.ledger()
            .with_mut(|li| li.timestamp = li.timestamp + 86_401);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) != CredentialStatus::Valid);

        // Renew for another 86_400 seconds from now
        client.renew_credential(&engineer, &86_400);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        assert_ne!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Renew for another 86_400 seconds from now
        client.renew_credential(&engineer, &86_400);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        let record = client.get_engineer(&engineer);
        assert_eq!(record.expires_at, env.ledger().timestamp() + 86_400);
    }

    #[test]
    fn test_renew_credential_early_renewal_preserves_remaining_validity() {
        // An engineer renews while 25 days are still left on their credential.
        // The new period should stack on top of the remaining validity, not replace it.
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[2u8; 32]);

        const DAY: u64 = 86_400;
        let initial_validity: u64 = 30 * DAY; // 30-day credential
        let elapsed: u64 = 5 * DAY; // renew after 5 days (25 days remain)
        let new_validity: u64 = 30 * DAY; // add another 30 days

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &initial_validity, &None);

        let original = client.get_engineer(&engineer);
        let now_before_renewal = original.issued_at; // ledger starts at issued_at

        // Advance ledger by 5 days (25 days of original validity still remain)
        env.ledger()
            .with_mut(|li| li.timestamp = now_before_renewal + elapsed);

        client.renew_credential(&engineer, &new_validity);

        let renewed = client.get_engineer(&engineer);

        // Expected: original expiry (now + 25 days) + 30 new days = now + 55 days
        let expected_expires_at = original.expires_at + new_validity;
        assert_eq!(
            renewed.expires_at, expected_expires_at,
            "Early renewal must extend from current expires_at, not from now"
        );

        // Sanity: the result is strictly more than just `now + new_validity` (remaining days preserved)
        let now = env.ledger().timestamp();
        assert!(
            renewed.expires_at > now + new_validity,
            "New expiry should exceed now + new_validity because remaining validity was stacked"
        );
    }

    #[test]
    fn test_renew_credential_short_validity_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let result = client.try_renew_credential(&engineer, &1);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidValidityPeriod as u32,
            ))),
        );
    }

    #[test]
    fn test_renew_credential_before_expiry_preserves_original_fields() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[7u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &100_000, &None);

        let original = client.get_engineer(&engineer);
        env.ledger().with_mut(|li| li.timestamp += 250);

        client.renew_credential(&engineer, &86_400);

        let renewed = client.get_engineer(&engineer);
        assert_eq!(renewed.issued_at, original.issued_at);
        assert_eq!(renewed.credential_hash, original.credential_hash);
        assert_eq!(renewed.issuer, original.issuer);
        assert_eq!(renewed.expires_at, original.expires_at + 86_400);
        assert!(renewed.expires_at > original.expires_at);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_renew_credential_revoked_engineer_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&engineer);

        let result = client.try_renew_credential(&engineer, &31_536_000);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::CredentialRevoked as u32,
            ))),
        );
    }

    #[test]
    fn test_renew_credential_fails_when_issuer_removed() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Remove the issuer after registration
        client.remove_trusted_issuer(&admin, &issuer);

        let result = client.try_renew_credential(&engineer, &31_536_000);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::IssuerRemoved as u32,
            ))),
        );
    }

    #[test]
    fn test_renew_credential_unknown_engineer_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let unknown = Address::generate(&env);
        let result = client.try_renew_credential(&unknown, &31_536_000);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerNotFound as u32,
            ))),
        );
    }

    #[test]
    fn test_renew_credential_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &100_000, &None);
        let previous_expires_at = client.get_engineer(&engineer).expires_at;
        client.renew_credential(&engineer, &86_400);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("RNW_CRED"));
        assert_eq!(t1, engineer);

        let renewed_at = env.ledger().timestamp();
        let (emitted_issuer, old_expires_at, new_expires_at, emitted_renewed_at): (
            Address,
            u64,
            u64,
            u64,
        ) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_issuer, issuer);
        assert_eq!(old_expires_at, previous_expires_at);
        assert_eq!(new_expires_at, previous_expires_at + 86_400);
        assert_eq!(emitted_renewed_at, renewed_at);
    }

    #[test]
    fn test_renew_credential_extends_ttl() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);
        client.renew_credential(&engineer, &31_536_000);

        let contract_id = client.address.clone();
        let ttl = env.as_contract(&contract_id, || {
            env.storage().persistent().get_ttl(&engineer_key(&engineer))
        });
        assert!(ttl > 0, "TTL should be extended after renewal");
    }

    #[test]
    fn test_remove_trusted_issuer_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        client.remove_trusted_issuer(&admin, &issuer);

        let events = env.events().all();
        assert!(events.len() >= 1);

        let remove_event = events.get(0).unwrap();
        let (_, topics, data) = remove_event;

        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("ISS_RM"));
        assert_eq!(t1, admin);

        let (emitted_issuer,): (Address,) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_issuer, issuer);
    }

    #[test]
    fn test_get_trusted_issuers_consistent_after_add_and_remove() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer_a = Address::generate(&env);
        let issuer_b = Address::generate(&env);

        // Empty initially
        assert_eq!(client.get_trusted_issuers().len(), 0);

        // Add both
        client.add_trusted_issuer(&admin, &issuer_a);
        client.add_trusted_issuer(&admin, &issuer_b);
        let list = client.get_trusted_issuers();
        assert_eq!(list.len(), 2);
        assert!(list.contains(issuer_a.clone()));
        assert!(list.contains(issuer_b.clone()));

        // Remove one — list must stay consistent
        client.remove_trusted_issuer(&admin, &issuer_a);
        let list = client.get_trusted_issuers();
        assert_eq!(list.len(), 1);
        assert!(!list.contains(issuer_a.clone()));
        assert!(list.contains(issuer_b.clone()));

        // is_trusted_issuer must agree with the list
        assert!(!client.is_trusted_issuer(&issuer_a));
        assert!(client.is_trusted_issuer(&issuer_b));
    }

    #[test]
    fn test_remove_nonexistent_issuer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let nonexistent_issuer = Address::generate(&env);

        assert_eq!(
            client.try_remove_trusted_issuer(&admin, &nonexistent_issuer),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::IssuerNotFound as u32
            )))
        );
    }

    #[test]
    fn test_remove_trusted_issuer_revokes_engineers() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let engineer1 = Address::generate(&env);
        let engineer2 = Address::generate(&env);
        let hash1 = BytesN::from_array(&env, &[1u8; 32]);
        let hash2 = BytesN::from_array(&env, &[2u8; 32]);

        // Add issuer as trusted
        client.add_trusted_issuer(&admin, &issuer);

        // Register two engineers
        client.register_engineer(&engineer1, &hash1, &issuer, &31_536_000, &None);
        client.register_engineer(&engineer2, &hash2, &issuer, &31_536_000, &None);

        // Verify engineers are active
        assert!(client.verify_engineer(&engineer1) == CredentialStatus::Valid);
        assert!(client.verify_engineer(&engineer2) == CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer1), CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer2), CredentialStatus::Valid);

        // Remove the trusted issuer
        client.remove_trusted_issuer(&admin, &issuer);

        // Verify engineers are now revoked
        assert!(client.verify_engineer(&engineer1) != CredentialStatus::Valid);
        assert!(client.verify_engineer(&engineer2) != CredentialStatus::Valid);
        assert_ne!(client.verify_engineer(&engineer1), CredentialStatus::Valid);
        assert_ne!(client.verify_engineer(&engineer2), CredentialStatus::Valid);

        // Check status
        assert_eq!(
            client.get_engineer_status(&engineer1),
            EngineerStatus::Revoked
        );
        assert_eq!(
            client.get_engineer_status(&engineer2),
            EngineerStatus::Revoked
        );
    }

    #[test]
    fn test_different_issuer_cannot_revoke_another_issuers_engineer() {
        let env = Env::default();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let admin = Address::generate(&env);
        let engineer = Address::generate(&env);
        let issuer_a = Address::generate(&env);
        let issuer_b = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &admin,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "initialize_admin",
                args: (admin.clone(), admin.clone()).into_val(&env),
                sub_invokes: &[],
            },
        }]);
        client.initialize_admin(&admin, &admin);

        // Add both issuers as trusted
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &admin,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "add_trusted_issuer",
                args: (admin.clone(), issuer_a.clone()).into_val(&env),
                sub_invokes: &[],
            },
        }]);
        client.add_trusted_issuer(&admin, &issuer_a);
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &admin,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "add_trusted_issuer",
                args: (admin.clone(), issuer_b.clone()).into_val(&env),
                sub_invokes: &[],
            },
        }]);
        client.add_trusted_issuer(&admin, &issuer_b);

        // Issuer A registers the engineer
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &issuer_a,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "register_engineer",
                args: (
                    engineer.clone(),
                    hash.clone(),
                    issuer_a.clone(),
                    31_536_000u64,
                    Option::<soroban_sdk::String>::None,
                )
                    .into_val(&env),
                sub_invokes: &[],
            },
        }]);
        client.register_engineer(&engineer, &hash, &issuer_a, &31_536_000, &None);

        // Issuer B attempts to revoke — should fail because record.issuer is issuer_a
        // Restrict to only issuer_b's auth so issuer_a.require_auth() fails
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &issuer_b,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "revoke_credential",
                args: (engineer.clone(),).into_val(&env),
                sub_invokes: &[],
            },
        }]);

        // This should panic because issuer_b is not the original issuer
        // The require_auth will fail because record.issuer is issuer_a, not issuer_b
        let result = client.try_revoke_credential(&engineer);
        assert!(
            result.is_err(),
            "Different issuer should not be able to revoke"
        );
    }

    #[test]
    fn test_register_engineer_zero_validity_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let result = client.try_register_engineer(&engineer, &hash, &issuer, &0, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidValidityPeriod as u32,
            ))),
        );
    }

    #[test]
    fn test_register_engineer_rejects_active_duplicate() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Attempt to re-register the same active engineer
        let result = client.try_register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerAlreadyRegistered as u32,
            ))),
        );
    }

    #[test]
    fn test_register_engineer_allows_reregistration_after_revoke() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Revoke the credential
        client.revoke_credential(&engineer);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) != CredentialStatus::Valid);

        // Should be able to re-register after revocation
        let new_hash = BytesN::from_array(&env, &[2u8; 32]);
        client.register_engineer(&engineer, &new_hash, &issuer, &31_536_000, &None);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        assert_ne!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Should be able to re-register after revocation
        let new_hash = BytesN::from_array(&env, &[2u8; 32]);
        client.register_engineer(&engineer, &new_hash, &issuer, &31_536_000, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_register_engineer_rejects_duplicate_registration_when_active() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash1 = BytesN::from_array(&env, &[1u8; 32]);
        let hash2 = BytesN::from_array(&env, &[2u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);

        // First registration succeeds
        client.register_engineer(&engineer, &hash1, &issuer, &31_536_000, &None);
        assert!(client.verify_engineer(&engineer, &None::<Symbol>) == CredentialStatus::Valid);
        client.register_engineer(&engineer, &hash1, &issuer, &31_536_000, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Second registration with same engineer (still active) must panic
        let result = client.try_register_engineer(&engineer, &hash2, &issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerAlreadyRegistered as u32,
            ))),
        );
    }

    #[test]
    fn test_register_engineer_rejects_invalid_credential_hash() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let invalid_hash = BytesN::from_array(&env, &[0u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);

        let result =
            client.try_register_engineer(&engineer, &invalid_hash, &issuer, &31_536_000, &None);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidCredentialHash as u32,
            ))),
        );
    }

    #[test]
    fn test_no_duplicate_in_issuer_list_after_reregistration() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&engineer);

        let new_hash = BytesN::from_array(&env, &[2u8; 32]);
        client.register_engineer(&engineer, &new_hash, &issuer, &31_536_000, &None);

        // Engineer address must appear exactly once in the issuer's list
        let list = client.get_engineers_by_issuer(&issuer);
        let count = list.iter().filter(|a| *a == engineer).count();
        assert_eq!(
            count, 1,
            "Engineer address must not be duplicated after re-registration"
        );
    }

    #[test]
    fn test_get_engineers_returns_summaries_with_credential_state() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let eng1 = Address::generate(&env);
        let eng2 = Address::generate(&env);
        let hash1 = BytesN::from_array(&env, &[1u8; 32]);
        let hash2 = BytesN::from_array(&env, &[2u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&eng1, &hash1, &issuer, &31_536_000, &None);
        client.register_engineer(&eng2, &hash2, &issuer, &31_536_000, &None);
        client.revoke_credential(&eng2);

        let summaries = client.get_engineers();
        assert_eq!(summaries.len(), 2);

        let s1 = summaries.get(0).unwrap();
        assert_eq!(s1.address, eng1);
        assert_eq!(s1.issuer, issuer);
        assert_eq!(s1.credential_hash, hash1);
        assert!(s1.active);
        assert_eq!(s1.status, CredentialStatus::Valid);
        assert!(s1.suspension_end_time.is_none());

        let s2 = summaries.get(1).unwrap();
        assert_eq!(s2.address, eng2);
        assert_eq!(s2.issuer, issuer);
        assert_eq!(s2.credential_hash, hash2);
        assert!(!s2.active);
        assert_eq!(s2.status, CredentialStatus::Revoked);
    }

    #[test]
    fn test_get_engineers_empty_when_no_engineers() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        assert_eq!(client.get_engineers().len(), 0);
    }

    #[test]
    fn test_get_engineer_status_active() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        assert_eq!(
            client.get_engineer_status(&engineer),
            EngineerStatus::Active
        );
    }

    #[test]
    fn test_get_engineer_status_revoked() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&engineer);

        assert_eq!(
            client.get_engineer_status(&engineer),
            EngineerStatus::Revoked
        );
    }

    #[test]
    fn test_get_engineer_status_expired() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None); // 1 day validity
        env.ledger().set_timestamp(86_401); // Move time past expiry

        assert_eq!(
            client.get_engineer_status(&engineer),
            EngineerStatus::Expired
        );
    }

    #[test]
    fn test_get_engineer_status_not_found() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let engineer = Address::generate(&env);
        assert_eq!(
            client.get_engineer_status(&engineer),
            EngineerStatus::NotFound
        );
    }

    #[test]
    fn test_get_active_engineers_by_issuer_filters_revoked() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let eng1 = Address::generate(&env);
        let eng2 = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&eng1, &hash, &issuer, &31_536_000, &None);
        client.register_engineer(&eng2, &hash, &issuer, &31_536_000, &None);

        // All engineers should be in the full list
        let all = client.get_engineers_by_issuer(&issuer);
        assert_eq!(all.len(), 2);

        // All should be active initially
        let active = client.get_active_engineers_by_issuer(&issuer);
        assert_eq!(active.len(), 2);

        // Revoke one
        client.revoke_credential(&eng1);

        // Full list still has both
        let all = client.get_engineers_by_issuer(&issuer);
        assert_eq!(all.len(), 2);

        // Active list has only one
        let active = client.get_active_engineers_by_issuer(&issuer);
        assert_eq!(active.len(), 1);
        assert_eq!(active.get(0).unwrap(), eng2);
    }

    // Closes #776
    #[test]
    fn test_get_active_engineers_by_issuer_excludes_revoked_and_expired() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let eng_valid = Address::generate(&env);
        let eng_revoked = Address::generate(&env);
        let eng_expired = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[2u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);

        // Valid engineer: 1-year credential, well within the window
        client.register_engineer(&eng_valid, &hash, &issuer, &31_536_000, &None);
        // Revoked engineer: registered with same long validity, then immediately revoked
        client.register_engineer(&eng_revoked, &hash, &issuer, &31_536_000, &None);
        // Expired engineer: registered with a 1-day credential
        client.register_engineer(&eng_expired, &hash, &issuer, &86_400, &None);

        client.revoke_credential(&eng_revoked);

        // Advance ledger time past the expired engineer's expiry (86_400 seconds)
        env.ledger().set_timestamp(86_401);

        // Confirm individual statuses
        assert_eq!(client.get_engineer_status(&eng_valid), EngineerStatus::Active);
        assert_eq!(client.get_engineer_status(&eng_revoked), EngineerStatus::Revoked);
        assert_eq!(client.get_engineer_status(&eng_expired), EngineerStatus::Expired);

        // All three remain in the full issuer list
        let all = client.get_engineers_by_issuer(&issuer);
        assert_eq!(all.len(), 3);

        // get_active_engineers_by_issuer must return only the valid engineer
        let active = client.get_active_engineers_by_issuer(&issuer);
        assert_eq!(active.len(), 1);
        assert_eq!(active.get(0).unwrap(), eng_valid);
    }

    #[test]
    fn test_propose_and_accept_admin() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);
        client.accept_admin();

        assert_eq!(client.get_admin(), new_admin);
    }

    #[test]
    fn test_accept_admin_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);
        client.accept_admin();

        let events = env.events().all();
        assert!(events.len() >= 1);

        // setup emits 1 event, propose_admin emits 2, accept_admin emits 2
        // The final ADMIN_SET non-audit event is the last one
        let (_, topics, data) = events.last().unwrap();
        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("ADMIN_SET"));

        let (emitted_admin,): (Address,) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_admin, new_admin);
    }

    #[test]
    fn test_propose_admin_unauthorized() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unauthorized = Address::generate(&env);
        let new_admin = Address::generate(&env);

        assert_eq!(
            client.try_propose_admin(&unauthorized, &new_admin),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedAdmin as u32
            )))
        );
    }

    #[test]
    fn test_accept_admin_unauthorized() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        let unauthorized = Address::generate(&env);

        client.propose_admin(&admin, &new_admin);

        // Try to accept as unauthorized address
        use soroban_sdk::IntoVal;
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &unauthorized,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "accept_admin",
                args: ().into_val(&env),
                sub_invokes: &[],
            },
        }]);
        assert!(client.try_accept_admin().is_err());
    }

    #[test]
    fn test_propose_admin_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);

        let events = env.events().all();
        // propose_admin non-audit event: search for it by finding (PROP_ADM) topic
        // (setup/initialize_admin emits audit events first, propose_admin emits 2 events)
        let mut found = None;
        for i in 0..events.len() {
            let (_, t, d) = events.get(i).unwrap();
            use soroban_sdk::TryIntoVal;
            if let Ok(s) = TryIntoVal::<_, Symbol>::try_into_val(&t.get(0).unwrap(), &env) {
                if s == EVENT_PROP_ADMIN {
                    found = Some((t, d));
                    break;
                }
            }
        }
        let (topics, data) = found.expect("PROP_ADM event not found");

        use soroban_sdk::TryIntoVal;
        let topic: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        assert_eq!(topic, EVENT_PROP_ADMIN);
        let (emitted_admin, emitted_new_admin): (Address, Address) =
            data.try_into_val(&env).unwrap();
        assert_eq!(emitted_admin, admin);
        assert_eq!(emitted_new_admin, new_admin);
    }

    #[test]
    fn test_pause_state_persists_across_instance_ttl_boundary() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        // Pause the contract
        client.pause(&admin);
        assert!(client.is_paused());

        // Simulate instance TTL expiry by wiping instance storage
        env.as_contract(&client.address, || {
            env.storage().instance().remove(&admin_key());
            env.storage().instance().remove(&pending_admin_key());
        });

        // PAUSED_KEY lives in persistent storage — must still be true
        assert!(
            client.is_paused(),
            "pause state must survive instance TTL expiry"
        );

        // Writes must still be blocked
        let engineer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        assert_eq!(
            client.try_register_engineer(&engineer, &hash, &issuer, &31_536_000, &None),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::Paused as u32
            )))
        );
    }

    #[test]
    fn test_initialize_admin_rejects_non_deployer() {
        let env = Env::default();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let deployer = Address::generate(&env);
        let attacker = Address::generate(&env);

        use soroban_sdk::IntoVal;
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &attacker,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &contract_id,
                fn_name: "initialize_admin",
                args: (&attacker, &attacker).into_val(&env),
                sub_invokes: &[],
            },
        }]);

        let result = client.try_initialize_admin(&deployer, &attacker);
        assert!(
            result.is_err(),
            "non-deployer must not be able to initialize"
        );
    }

    fn setup_engineer(
        env: &Env,
        client: &EngineerRegistryClient,
        issuer: &Address,
        seed: u8,
    ) -> Address {
        let engineer = Address::generate(env);
        client.register_engineer(
            &engineer,
            &BytesN::from_array(env, &[seed; 32]),
            issuer,
            &31_536_000,
            &None,
        );
        engineer
    }

    proptest::proptest! {
        #[test]
        fn service_area_membership_matches_every_region_combination(
            selected in proptest::array::uniform5(proptest::bool::ANY),
        ) {
            let env = Env::default();
            env.mock_all_auths();
            let (client, admin) = setup(&env);
            let issuer = Address::generate(&env);
            client.add_trusted_issuer(&admin, &issuer);
            let engineer = setup_engineer(&env, &client, &issuer, 201);
            let regions = [
                Region::NorthAmerica,
                Region::LatinAmerica,
                Region::Europe,
                Region::MiddleEastAfrica,
                Region::AsiaPacific,
            ];
            let mut configured = soroban_sdk::Vec::new(&env);
            for (index, region) in regions.iter().enumerate() {
                if selected[index] {
                    configured.push_back(*region);
                }
            }

            client.set_engineer_service_area(&engineer, &configured);

            for (index, region) in regions.iter().enumerate() {
                let matches = client
                    .get_engineers_for_region(region)
                    .contains(&engineer);
                assert_eq!(
                    matches,
                    selected[index],
                    "region membership diverged for region index {index}"
                );
            }
        }
    }

    #[test]
    fn ce_compliance_matches_reference_window_model() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        let engineer = setup_engineer(&env, &client, &issuer, 202);
        let specialization = symbol_short!("solar_pnl");
        client.add_specialization(&issuer, &engineer, &specialization);
        client.set_ce_requirement(&admin, &specialization, &10, &100);

        env.ledger().set_timestamp(1_000);
        let now = env.ledger().timestamp();
        let completions = [
            ContinuingEducation { hours: 4, completed_at: now, topic: specialization.clone() },
            ContinuingEducation { hours: 7, completed_at: now - 50, topic: specialization.clone() },
            ContinuingEducation { hours: 100, completed_at: now - 101, topic: specialization.clone() },
            ContinuingEducation { hours: 100, completed_at: now, topic: symbol_short!("wind_turb") },
        ];
        for completion in completions.iter() {
            client.register_ce_completion(&admin, &engineer, completion);
        }

        let required_hours = 10u32;
        let cutoff = now.saturating_sub(100);
        let reference_hours = completions
            .iter()
            .filter(|completion| {
                completion.topic == specialization && completion.completed_at >= cutoff
            })
            .map(|completion| completion.hours)
            .sum::<u32>();

        assert_eq!(
            client.verify_engineer_ce_compliance(&engineer),
            reference_hours >= required_hours
        );
    }

    #[test]
    fn apprenticeship_scenario_promotes_engineer_after_mentor_approval() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let issuer = Address::generate(&env);
        let mentor = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        let apprentice = setup_engineer(&env, &client, &issuer, 203);

        client.start_apprenticeship(&apprentice, &mentor, &100);
        assert_eq!(client.get_engineer_tier(&apprentice), EngineerTier::Apprentice);
        assert_eq!(
            client.try_complete_apprenticeship(&apprentice),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::ApprenticeshipNotComplete as u32,
            )))
        );

        client.record_apprenticeship_hours(&apprentice, &60);
        client.record_apprenticeship_hours(&apprentice, &60);
        client.complete_apprenticeship(&apprentice);

        assert_eq!(client.get_engineer_tier(&apprentice), EngineerTier::Full);
        assert_eq!(
            client.try_get_engineer_tier(&apprentice).unwrap(),
            EngineerTier::Full
        );
    }

    #[test]
    fn conflict_history_invariant_tracks_override_state() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let engineer = Address::generate(&env);
        let interests = soroban_sdk::vec![&env, 41u64, 42u64];

        client.register_engineer_interests(&engineer, &interests);
        assert!(client.check_conflict_of_interest(&engineer, &41));
        assert!(client.check_conflict_of_interest(&engineer, &42));
        assert!(!client.check_conflict_of_interest(&engineer, &43));

        client.approve_conflict_override(&engineer, &41);

        assert!(!client.check_conflict_of_interest(&engineer, &41));
        assert!(client.check_conflict_of_interest(&engineer, &42));
        let history = client.get_conflict_history(&engineer);
        assert_eq!(history.len(), 2);
        assert_eq!(history.get(0).unwrap().asset_id, 41);
        assert!(history.get(0).unwrap().overridden);
        assert!(!history.get(1).unwrap().overridden);
    }

    #[test]
    fn test_batch_verify_engineers_all_active() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        let issuer = Address::generate(&env);
        client.initialize_admin(&admin, &admin);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = setup_engineer(&env, &client, &issuer, 1);
        let e2 = setup_engineer(&env, &client, &issuer, 2);
        let e3 = setup_engineer(&env, &client, &issuer, 3);

        let results = client.batch_verify_engineers(&soroban_sdk::vec![&env, e1, e2, e3]);
        assert_eq!(results.len(), 3);
        assert_eq!(results.get(0).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(1).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(2).unwrap(), CredentialStatus::Valid);
    }

    #[test]
    fn test_batch_verify_engineers_all_inactive() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        let issuer = Address::generate(&env);
        client.initialize_admin(&admin, &admin);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = setup_engineer(&env, &client, &issuer, 20);
        let e2 = setup_engineer(&env, &client, &issuer, 21);
        client.revoke_credential(&e1);
        client.revoke_credential(&e2);

        let results = client.batch_verify_engineers(&soroban_sdk::vec![&env, e1, e2]);
        assert_eq!(results.len(), 2);
        assert_ne!(results.get(0).unwrap(), CredentialStatus::Valid);
        assert_ne!(results.get(1).unwrap(), CredentialStatus::Valid);
    }

    #[test]
    fn test_get_engineer_count() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        // Counter starts at 0
        assert_eq!(client.get_engineer_count(), 0);

        // Register first engineer, count should be 1
        let engineer1 = Address::generate(&env);
        let hash1 = BytesN::from_array(&env, &[1u8; 32]);
        client.register_engineer(&engineer1, &hash1, &issuer, &31_536_000, &None);
        assert_eq!(client.get_engineer_count(), 1);

        // Register second engineer, count should be 2
        let engineer2 = Address::generate(&env);
        let hash2 = BytesN::from_array(&env, &[2u8; 32]);
        client.register_engineer(&engineer2, &hash2, &issuer, &31_536_000, &None);
        assert_eq!(client.get_engineer_count(), 2);

        // Register third engineer, count should be 3
        let engineer3 = Address::generate(&env);
        let hash3 = BytesN::from_array(&env, &[3u8; 32]);
        client.register_engineer(&engineer3, &hash3, &issuer, &31_536_000, &None);
        assert_eq!(client.get_engineer_count(), 3);
    }

    #[test]
    fn test_verify_engineer_distinguishes_not_found_from_revoked() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        let issuer = Address::generate(&env);
        client.initialize_admin(&admin, &admin);
        client.add_trusted_issuer(&admin, &issuer);

        let engineer = Address::generate(&env);
        let never_registered = Address::generate(&env);

        // Never-registered engineer returns NotFound
        assert_eq!(
            client.verify_engineer(&never_registered, &None::<Symbol>),
            CredentialStatus::NotFound,
            "never-registered engineer should return NotFound"
        );

        // Register an engineer
        client.register_engineer(
            &engineer,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        // Active engineer returns Valid
        assert_eq!(
            client.verify_engineer(&engineer, &None::<Symbol>),
            CredentialStatus::Valid,
            "active engineer should return Valid"
        );

        // Revoke the engineer
        client.revoke_credential(&engineer);

        // Revoked engineer returns Revoked
        assert_eq!(
            client.verify_engineer(&engineer, &None::<Symbol>),
            CredentialStatus::Revoked,
            "revoked engineer should return Revoked"
        );

        // Never-registered still returns NotFound
        assert_eq!(
            client.verify_engineer(&never_registered, &None::<Symbol>),
            CredentialStatus::NotFound,
            "never-registered engineer should still return NotFound after other operations"
        );
    }

    #[test]
    fn test_verify_engineer_succeeds_while_paused() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.pause(&admin);
        assert!(client.is_paused());

        // reads must still work while paused so the lifecycle contract isn't blocked
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&Address::generate(&env)), CredentialStatus::NotFound);
    }

    // --- Grace Period Tests ---

    #[test]
    fn test_get_credential_status_valid() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);

        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Valid
        );
    }

    #[test]
    fn test_get_credential_status_in_grace_period() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity_period = 86_400; // 1 day
        client.register_engineer(&engineer, &hash, &issuer, &validity_period, &None);

        // Advance to just after expiry but within grace period
        // Grace period is 7 days (604_800 seconds)
        env.ledger()
            .set_timestamp(base_time + validity_period + 100_000); // 1 day + ~1.15 days

        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::GracePeriod
        );
    }

    #[test]
    fn test_get_credential_status_hard_expired() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity_period = 86_400; // 1 day
        client.register_engineer(&engineer, &hash, &issuer, &validity_period, &None);

        // Advance past grace period (7 days + 1 second)
        env.ledger()
            .set_timestamp(base_time + validity_period + 7 * 86_400 + 1);

        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::HardExpired
        );
    }

    #[test]
    fn test_get_credential_status_revoked() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        client.revoke_credential(&engineer);

        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Revoked
        );
    }

    #[test]
    fn test_get_credential_status_not_found() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unknown = Address::generate(&env);
        assert_eq!(
            client.get_credential_status(&unknown),
            CredentialStatus::NotFound
        );
    }

    #[test]
    fn test_grace_period_boundary_at_expiry_edge() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity = 86_400u64;
        client.register_engineer(&engineer, &hash, &issuer, &validity, &None);

        // Exactly at expiry time
        env.ledger().set_timestamp(base_time + validity);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::GracePeriod
        );

        // One second before expiry
        env.ledger().set_timestamp(base_time + validity - 1);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Valid
        );
    }

    #[test]
    fn test_grace_period_boundary_at_grace_end() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity = 86_400u64;
        let grace_end = base_time + validity + 7 * 86_400;

        client.register_engineer(&engineer, &hash, &issuer, &validity, &None);

        // At the exact end of grace period boundary
        env.ledger().set_timestamp(grace_end);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::HardExpired
        );

        // One second before grace end
        env.ledger().set_timestamp(grace_end - 1);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::GracePeriod
        );
    }

    #[test]
    fn test_renew_credential_during_grace_period() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);

        // Advance into grace period
        env.ledger().set_timestamp(base_time + 86_401);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::GracePeriod
        );

        // Renew during grace period
        client.renew_credential(&engineer, &86_400);

        // After renewal, should be valid again
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Valid
        );

        let record = client.get_engineer(&engineer);
        assert!(record.expires_at > env.ledger().timestamp());
    }

    // --- Issue: batch_verify_engineers ---

    #[test]
    fn test_batch_verify_engineers_all_valid() {
    #[test]
    fn test_renew_credential_hard_expired_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        // Register engineer with 1 day validity
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None);

        assert_eq!(results.len(), 3);
        assert_eq!(results.get(0).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(1).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(2).unwrap(), CredentialStatus::Valid);
    }

    // --- #752: upgrade timelock tests ---

    #[test]
    fn test_execute_upgrade_before_timelock_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let hash = BytesN::from_array(&env, &[0xabu8; 32]);
        client.propose_upgrade(&admin, &hash);
        // Advance beyond grace period (default 7 days = 604_800 seconds)
        // Expiry: base_time + 86_400
        // Grace period end: base_time + 86_400 + 604_800 = base_time + 691_200
        env.ledger().set_timestamp(base_time + 691_201);

        // Verify credential is hard-expired
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::HardExpired
        );

        // Attempt to renew hard-expired credential should fail
        let result = client.try_renew_credential(&engineer, &86_400);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::CredentialExpired as u32
            ))),
        );
    }
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);
        // Default is 7 days = 604_800 seconds
        assert_eq!(client.get_grace_period(), 7 * 86_400u64);
    }

    #[test]
    fn test_set_grace_period_updates_credential_status() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let hash = BytesN::from_array(&env, &[0xabu8; 32]);
        client.propose_upgrade(&admin, &hash);

        let base = env.ledger().timestamp();
        env.ledger().set_timestamp(base + TIMELOCK_DELAY_SECS + 1);

        client.execute_upgrade(&admin);
    }

    #[test]
    fn test_batch_verify_engineers_mixed() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity = 86_400u64;
        client.register_engineer(&engineer, &hash, &issuer, &validity, &None);

        client.revoke_credential(&revoked);
        env.ledger().with_mut(|li| li.timestamp += 86_401);
        // Shrink grace period to 1 hour
        client.set_grace_period(&admin, &3_600u64);
        assert_eq!(client.get_grace_period(), 3_600u64);

        // 2 hours after expiry → past 1h grace period → HardExpired
        env.ledger().set_timestamp(base_time + validity + 7_200);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::HardExpired
        );

        assert_eq!(results.len(), 3);
        assert_eq!(results.get(0).unwrap(), CredentialStatus::Valid, "valid engineer must be true");
        assert_ne!(results.get(1).unwrap(), CredentialStatus::Valid, "revoked engineer must be false");
        assert_ne!(results.get(2).unwrap(), CredentialStatus::Valid, "expired engineer must be false");
    }

    #[test]
    fn test_grace_period_within_window() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        let base_time = env.ledger().timestamp();
        let validity = 86_400u64;
        client.register_engineer(&engineer, &hash, &issuer, &validity, &None);

        client.set_grace_period(&admin, &3_600u64);
        assert_eq!(client.get_grace_period(), 3_600u64);

        // Within 1h grace period → GracePeriod
        env.ledger().set_timestamp(base_time + validity + 1_800);
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::GracePeriod
        );
    }

    #[test]
    fn test_set_grace_period_unauthorized() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let non_admin = Address::generate(&env);
        let result = client.try_set_grace_period(&non_admin, &3_600u64);
        assert!(result.is_err());
    }

    // --- Issue: batch_verify_engineers ---

    #[test]
    fn test_batch_verify_engineers_all_valid() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        let e3 = Address::generate(&env);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e3,
            &BytesN::from_array(&env, &[3u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        let batch = soroban_sdk::vec![&env, e1, e2, e3];
        let results = client.batch_verify_engineers(&batch);

        assert_eq!(results.len(), 3);
        assert_eq!(results.get(0).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(1).unwrap(), CredentialStatus::Valid);
        assert_eq!(results.get(2).unwrap(), CredentialStatus::Valid);
    }

    // --- #752: upgrade timelock tests ---

    #[test]
    fn test_execute_upgrade_before_timelock_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let hash = BytesN::from_array(&env, &[0xabu8; 32]);
        client.propose_upgrade(&admin, &hash);

        let result = client.try_execute_upgrade(&admin);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::TimelockNotExpired as u32,
            ))),
        );
    }

    #[test]
    fn test_batch_verify_engineers_mixed() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let valid = Address::generate(&env);
        let revoked = Address::generate(&env);
        let expired = Address::generate(&env);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(
            &valid,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &revoked,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &expired,
            &BytesN::from_array(&env, &[3u8; 32]),
            &issuer,
            &86_400,
            &None,
        );

        client.revoke_credential(&revoked);
        env.ledger().with_mut(|li| li.timestamp += 86_401);

        let batch = soroban_sdk::vec![&env, valid.clone(), revoked.clone(), expired.clone()];
        let results = client.batch_verify_engineers(&batch);

        assert_eq!(results.len(), 3);
        assert_eq!(
            results.get(0).unwrap(),
            CredentialStatus::Valid,
            "valid engineer must be Valid"
        );
        assert_eq!(
            results.get(1).unwrap(),
            CredentialStatus::Revoked,
            "revoked engineer must be Revoked"
        );
        assert_ne!(
            results.get(2).unwrap(),
            CredentialStatus::Valid,
            "expired engineer must not be Valid"
        );
    }

    #[test]
    fn test_execute_upgrade_after_timelock_succeeds() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let hash = BytesN::from_array(&env, &[0xabu8; 32]);
        client.propose_upgrade(&admin, &hash);

        let base = env.ledger().timestamp();
        env.ledger().set_timestamp(base + TIMELOCK_DELAY_SECS + 1);

        client.execute_upgrade(&admin);
    }

    #[test]
    fn test_batch_verify_engineers_all_invalid() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        let never_registered = Address::generate(&env);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        client.revoke_credential(&e1);
        client.revoke_credential(&e2);

        let batch = soroban_sdk::vec![&env, e1, e2, never_registered];
        let results = client.batch_verify_engineers(&batch);

        assert_eq!(results.len(), 3);
        assert_ne!(results.get(0).unwrap(), CredentialStatus::Valid, "revoked engineer must be false");
        assert_ne!(results.get(1).unwrap(), CredentialStatus::Valid, "revoked engineer must be false");
        assert_ne!(results.get(2).unwrap(), CredentialStatus::Valid, "never-registered engineer must be false");
        assert_ne!(
            results.get(0).unwrap(),
            CredentialStatus::Valid,
            "revoked engineer must not be Valid"
        );
        assert_ne!(
            results.get(1).unwrap(),
            CredentialStatus::Valid,
            "revoked engineer must not be Valid"
        );
        assert_eq!(
            results.get(2).unwrap(),
            CredentialStatus::NotFound,
            "never-registered engineer must be NotFound"
        );
    }

    // --- #752: upgrade timelock tests ---

    #[test]
    fn test_execute_upgrade_before_timelock_fails_duplicate_blocked_by_compile_guard() {
        let env = Env::default();
        env.mock_all_auths();
        let (_client, _admin) = setup(&env);
        // Intentional duplicate-test body removed from compilation.
    }

    #[test]
    fn test_execute_upgrade_after_timelock_succeeds_duplicate_blocked_by_compile_guard() {
        let env = Env::default();
        env.mock_all_auths();
        let (_client, _admin) = setup(&env);
        // Intentional duplicate-test body removed from compilation.
    }

    #[test]
    fn test_execute_upgrade_without_proposal_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let result = client.try_execute_upgrade(&admin);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::ProposalNotFound as u32,
            ))),
        );
    }

    #[test]
    fn test_propose_upgrade_non_admin_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let outsider = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[0xabu8; 32]);

        let result = client.try_propose_upgrade(&outsider, &hash);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedAdmin as u32,
            ))),
        );
    }

    // --- is_engineer_active Tests ---

    #[test]
    fn test_is_engineer_active_returns_false_for_unknown_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unknown_engineer = Address::generate(&env);
        assert!(!client.is_engineer_active(&unknown_engineer));
    }

    #[test]
    fn test_is_engineer_active_returns_true_for_active_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        assert!(client.is_engineer_active(&engineer));
    }

    #[test]
    fn test_is_engineer_active_returns_false_for_revoked_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert!(client.is_engineer_active(&engineer));

        client.revoke_credential(&engineer);
        assert!(!client.is_engineer_active(&engineer));
    }

    #[test]
    fn test_is_engineer_active_returns_false_for_expired_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &86_400, &None); // minimum 1-day validity

        // Advance past expiry
        let base = env.ledger().timestamp();
        env.ledger().set_timestamp(base + 86_401);

        assert!(!client.is_engineer_active(&engineer));
    }

    // --- Suspension tests (issue #882) ---

    fn setup_suspended_engineer(
        env: &Env,
        client: &EngineerRegistryClient,
        admin: &Address,
    ) -> (Address, Address) {
        let issuer = Address::generate(env);
        let engineer = Address::generate(env);
        client.add_trusted_issuer(admin, &issuer);
        client.register_engineer(
            &engineer,
            &BytesN::from_array(env, &[42u8; 32]),
            &issuer,
            &31_536_000,
        );
        (issuer, engineer)
    }

    #[test]
    fn test_get_reputation_default_is_zero() {
    fn test_suspend_engineer_makes_credential_suspended() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        let now = env.ledger().timestamp();
        client.suspend_engineer(
            &engineer,
            &(now + 86_400),
            &soroban_sdk::String::from_str(&env, "investigation"),
        );

        assert!(client.is_credential_suspended(&engineer));
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Suspended
        );
        assert_eq!(
            client.get_engineer_status(&engineer),
            EngineerStatus::Suspended
        );
        assert!(!client.is_engineer_active(&engineer));
    }

    #[test]
    fn test_suspension_lifts_after_end_time() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        let now = env.ledger().timestamp();
        let suspension_end = now + 3_600; // 1 hour
        client.suspend_engineer(
            &engineer,
            &suspension_end,
            &soroban_sdk::String::from_str(&env, "temp"),
        );

        assert!(client.is_credential_suspended(&engineer));

        // Advance past suspension end
        env.ledger().set_timestamp(suspension_end);
        assert!(!client.is_credential_suspended(&engineer));
        assert_eq!(
            client.get_credential_status(&engineer),
            CredentialStatus::Valid
        );
        assert!(client.is_engineer_active(&engineer));
    }

    #[test]
    fn test_suspend_revoked_engineer_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        client.revoke_credential(&engineer);

        let now = env.ledger().timestamp();
        let result = client.try_suspend_engineer(
            &engineer,
            &(now + 86_400),
            &soroban_sdk::String::from_str(&env, "reason"),
        );
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::CredentialRevoked as u32
            )))
        );
    }

    #[test]
    fn test_suspend_unknown_engineer_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let unknown = Address::generate(&env);
        let now = env.ledger().timestamp();
        let result = client.try_suspend_engineer(
            &unknown,
            &(now + 86_400),
            &soroban_sdk::String::from_str(&env, "reason"),
        );
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerNotFound as u32
            ))),
        );
    }

    /// #802: removing a trusted issuer must revoke all credentials issued by that issuer.
    /// verify_engineer for those engineers must return CredentialStatus::Revoked.
    #[test]
    fn test_verify_engineer_revoked_after_issuer_removal() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let issuer = Address::generate(&env);
        let engineer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &BytesN::from_array(&env, &[1u8; 32]), &issuer, &31_536_000, &None);
        client.remove_trusted_issuer(&admin, &issuer);
        assert_eq!(client.verify_engineer(&engineer), CredentialStatus::Revoked);
    }

    #[test]
    fn test_get_reputation_default_is_zero() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let engineer1 = Address::generate(&env);
        let engineer2 = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[2u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer1, &hash, &issuer, &31_536_000, &None);
        client.register_engineer(&engineer2, &BytesN::from_array(&env, &[3u8; 32]), &issuer, &31_536_000, &None);

        // Both engineers are valid before issuer removal.
        assert_eq!(client.verify_engineer(&engineer1), CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&engineer2), CredentialStatus::Valid);

        // Remove the issuer — all credentials issued by it must be batch-revoked.
        client.remove_trusted_issuer(&admin, &issuer);

        // Both engineers must now be revoked.
        assert_eq!(client.verify_engineer(&engineer1), CredentialStatus::Revoked);
        assert_eq!(client.verify_engineer(&engineer2), CredentialStatus::Revoked);
    }
        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        assert_eq!(client.get_reputation(&engineer), 0);
    }

    // --- Issue #827: get_total_engineer_count ---

    #[test]
    fn test_get_total_engineer_count_returns_u64() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        assert_eq!(client.get_reputation(&engineer), 0);
    }

    // --- Issue #827: get_total_engineer_count ---

    #[test]
    fn test_get_total_engineer_count_returns_u64() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        assert_eq!(client.get_total_engineer_count(), 0u64);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        client.register_engineer(&e1, &BytesN::from_array(&env, &[1u8; 32]), &issuer, &31_536_000, &None);
        client.register_engineer(&e2, &BytesN::from_array(&env, &[2u8; 32]), &issuer, &31_536_000, &None);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        assert_eq!(client.get_total_engineer_count(), 2u64);
    }

    // --- Reputation scoring ---

    #[test]
    fn test_update_reputation_increases_score() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        client.register_engineer(&e1, &BytesN::from_array(&env, &[1u8; 32]), &issuer, &31_536_000, &None);
        client.register_engineer(&e2, &BytesN::from_array(&env, &[2u8; 32]), &issuer, &31_536_000, &None);

        client.update_reputation(&e1, &100);
        client.update_reputation(&e2, &50);

        assert_eq!(client.get_reputation(&e1), 100);
        assert_eq!(client.get_reputation(&e2), 50);
    }

    #[test]
    fn test_update_reputation_increases_score() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[2u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.update_reputation(&engineer, &100);
        assert_eq!(client.get_reputation(&engineer), 100);

        client.update_reputation(&engineer, &200);
        assert_eq!(client.get_reputation(&engineer), 300);
    }

    #[test]
    fn test_update_reputation_decreases_score() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[3u8; 32]);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[3u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.update_reputation(&engineer, &500);
        client.update_reputation(&engineer, &-200);
        assert_eq!(client.get_reputation(&engineer), 300);
    }

    #[test]
    fn test_update_reputation_clamped_at_zero() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[4u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Subtract more than balance — should clamp to 0, not underflow
        client.update_reputation(&engineer, &-500);
        assert_eq!(client.get_reputation(&engineer), 0);
    }

    #[test]
    fn test_update_reputation_clamped_at_1000() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[5u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Add far more than max — should clamp to 1000
        client.update_reputation(&engineer, &2000);
        assert_eq!(client.get_reputation(&engineer), 1000);
    }

    #[test]
    fn test_get_reputation_returns_zero_for_unknown_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unknown = Address::generate(&env);
        assert_eq!(client.get_reputation(&unknown), 0);
    }

    // --- Issue #828: batch_revoke_credentials ---

    #[test]
    fn test_batch_revoke_credentials_revokes_active_engineers() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = Address::generate(&env);
        let e2 = Address::generate(&env);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );
        client.register_engineer(
            &e2,
            &BytesN::from_array(&env, &[2u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        client.update_reputation(&engineer, &500);
        client.update_reputation(&engineer, &-200);
        assert_eq!(client.get_reputation(&engineer), 300);
    }

    #[test]
    fn test_update_reputation_clamped_at_zero() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[3u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Subtract more than balance — should clamp to 0, not underflow
        client.update_reputation(&engineer, &-500);
        assert_eq!(client.get_reputation(&engineer), 0);
    }

    #[test]
    fn test_batch_revoke_credentials_exceeds_max_returns_error() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let mut batch = Vec::new(&env);
        for _ in 0..=50u32 {
            batch.push_back(Address::generate(&env));
        }

        let result = client.try_batch_revoke_credentials(&admin, &batch);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::BatchRevokeTooLarge as u32
            )))
        );
    }

    #[test]
    fn test_suspend_with_past_timestamp_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        // Advance ledger so we can use a "past" timestamp
        env.ledger().set_timestamp(10_000);
        let result = client.try_suspend_engineer(
            &engineer,
            &5_000, // in the past
            &soroban_sdk::String::from_str(&env, "reason"),
        );
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidSuspensionPeriod as u32
            ))),
        );
    }

    #[test]
    fn test_batch_revoke_credentials_non_admin_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let outsider = Address::generate(&env);
        let batch = Vec::new(&env);
        let result = client.try_batch_revoke_credentials(&outsider, &batch);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::UnauthorizedAdmin as u32,
            ))),
        );
    }

    #[test]
    fn test_suspend_with_current_timestamp_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        env.ledger().set_timestamp(10_000);
        // A suspension ending exactly now would be a no-op, so it must be rejected
        let result = client.try_suspend_engineer(
            &engineer,
            &10_000,
            &soroban_sdk::String::from_str(&env, "reason"),
        );
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::InvalidSuspensionPeriod as u32
            )))
        );
    }

    #[test]
    fn test_suspend_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (issuer, engineer) = setup_suspended_engineer(&env, &client, &admin);

        let now = env.ledger().timestamp();
        let until = now + 86_400;
        let reason = soroban_sdk::String::from_str(&env, "audit");
        client.suspend_engineer(&engineer, &until, &reason);

        use soroban_sdk::TryIntoVal;
        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, SUSPEND_TOPIC);
        assert_eq!(t1, engineer);

        let (emitted_issuer, emitted_until, _emitted_reason, emitted_at): (
            Address,
            u64,
            soroban_sdk::String,
            u64,
        ) = data.try_into_val(&env).unwrap();
        assert_eq!(emitted_issuer, issuer);
        assert_eq!(emitted_until, until);
        assert_eq!(emitted_at, now);
    }

    #[test]
    fn test_is_credential_suspended_false_for_unknown() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);
        let unknown = Address::generate(&env);
        assert!(!client.is_credential_suspended(&unknown));
    }

    #[test]
    fn test_is_credential_suspended_false_when_not_suspended() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);
        assert!(!client.is_credential_suspended(&engineer));
    }

    #[test]
    fn test_verify_engineer_returns_suspended_when_suspended() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        let now = env.ledger().timestamp();
        client.suspend_engineer(
            &engineer,
            &(now + 86_400),
            &soroban_sdk::String::from_str(&env, "review"),
        );

        assert_eq!(
            client.verify_engineer(&engineer, &None::<Symbol>),
            CredentialStatus::Suspended,
            "suspended engineer should return Suspended"
        );
    }

    #[test]
    fn test_batch_revoke_emits_event_per_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let e1 = Address::generate(&env);
        client.register_engineer(&e1, &BytesN::from_array(&env, &[1u8; 32]), &issuer, &31_536_000, &None);
        client.register_engineer(
            &e1,
            &BytesN::from_array(&env, &[1u8; 32]),
            &issuer,
            &31_536_000,
            &None,
        );

        let mut batch = Vec::new(&env);
        batch.push_back(e1.clone());
        client.batch_revoke_credentials(&admin, &batch);

        let events = env.events().all();
        let mut revoke_count = 0u32;
        for (_, topics, _) in events.iter() {
            use soroban_sdk::TryIntoVal;
            if let Some(t0) = topics.get(0) {
                let sym: Result<Symbol, _> = t0.try_into_val(&env);
                if let Ok(s) = sym {
                    if s == symbol_short!("REV_CRED") {
                        revoke_count += 1;
                    }
                }
            }
        }
        assert!(revoke_count >= 1, "Should emit REV_CRED event per engineer");
        let revoke_events: Vec<_> = events
            .iter()
            .filter(|(_, topics, _)| {
                use soroban_sdk::TryIntoVal;
                topics
                    .get(0)
                    .and_then(|v| v.try_into_val::<_, Symbol>(&env).ok())
                    .map(|s| s == symbol_short!("REV_CRED"))
                    .unwrap_or(false)
            })
            .collect();
        assert!(
            !revoke_events.is_empty(),
            "Should emit REV_CRED event per engineer"
        );
    }

    // --- Issue #829: notes field on Engineer ---

    #[test]
    fn test_update_reputation_clamped_at_1000() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[4u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);

        let engineer = Address::generate(&env);
        client.register_engineer(&engineer, &BytesN::from_array(&env, &[1u8; 32]), &issuer, &31_536_000, &None);
        client.update_reputation(&engineer, &2000);

        assert_eq!(client.get_reputation(&engineer), 1000);
    }

    #[test]
    fn test_register_engineer_with_notes() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[5u8; 32]);
        let notes = Some(String::from_str(&env, "Certified: High-Voltage Generators"));

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &notes);

        let record = client.get_engineer(&engineer);
        assert_eq!(record.notes, notes);
    }

    #[test]
    fn test_get_reputation_returns_zero_for_unknown_engineer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unknown = Address::generate(&env);
        assert_eq!(client.get_reputation(&unknown), 0);
    }

    #[test]
    fn test_register_engineer_without_notes_is_none() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.add_trusted_issuer(&admin, &issuer);

        let engineer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[6u8; 32]);

        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        let record = client.get_engineer(&engineer);
        assert!(record.notes.is_none());
    }

    #[test]
    fn test_register_issuer_adds_trusted_issuer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let asme = Address::generate(&env);
        assert!(!client.is_trusted_issuer(&asme));

        client.register_issuer(&asme);

        assert!(client.is_trusted_issuer(&asme));
        assert!(client.get_trusted_issuers().contains(asme.clone()));
    }

    #[test]
    fn test_register_multiple_issuers() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let asme = Address::generate(&env);
        let ieee = Address::generate(&env);
        let nfpa = Address::generate(&env);

        client.register_issuer(&asme);
        client.register_issuer(&ieee);
        client.register_issuer(&nfpa);

        let issuers = client.get_trusted_issuers();
        assert_eq!(issuers.len(), 3);
        assert!(issuers.contains(asme));
        assert!(issuers.contains(ieee));
        assert!(issuers.contains(nfpa));
    }

    #[test]
    fn test_register_issuer_requires_admin_auth() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        // Restrict auth to a non-admin signer; the stored admin's auth is missing
        // so the admin-only call must fail to authorize.
        let issuer = Address::generate(&env);
        let stranger = Address::generate(&env);
        env.mock_auths(&[soroban_sdk::testutils::MockAuth {
            address: &stranger,
            invoke: &soroban_sdk::testutils::MockAuthInvoke {
                contract: &client.address,
                fn_name: "register_issuer",
                args: (issuer.clone(),).into_val(&env),
                sub_invokes: &[],
            },
        }]);
        assert!(client.try_register_issuer(&issuer).is_err());
    }

    #[test]
    fn test_revoke_issuer_removes_from_trusted_list() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let asme = Address::generate(&env);
        let ieee = Address::generate(&env);
        client.register_issuer(&asme);
        client.register_issuer(&ieee);

        client.revoke_issuer(&asme);

        assert!(!client.is_trusted_issuer(&asme));
        assert!(client.is_trusted_issuer(&ieee));
        let issuers = client.get_trusted_issuers();
        assert_eq!(issuers.len(), 1);
        assert!(issuers.contains(ieee));
    }

    #[test]
    fn test_revoke_unknown_issuer_errors() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let unknown = Address::generate(&env);
        assert_eq!(
            client.try_revoke_issuer(&unknown),
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::IssuerNotFound as u32
            )))
        );
    }

    #[test]
    fn test_suspension_does_not_persist_after_expiry_via_batch() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);
        let (_, engineer) = setup_suspended_engineer(&env, &client, &admin);

        let now = env.ledger().timestamp();
        let end = now + 1_000;
        client.suspend_engineer(
            &engineer,
            &end,
            &soroban_sdk::String::from_str(&env, "tmp"),
        );

        // Still suspended
        let results = client.batch_verify_engineers(&soroban_sdk::vec![&env, engineer.clone()]);
        assert_ne!(results.get(0).unwrap(), CredentialStatus::Valid);

        env.ledger().set_timestamp(end);
        let results = client.batch_verify_engineers(&soroban_sdk::vec![&env, engineer.clone()]);
        assert_eq!(results.get(0).unwrap(), CredentialStatus::Valid, "suspension should have lifted");
    }

    #[test]
    fn test_engineers_from_different_issuers_verify_independently() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let asme = Address::generate(&env);
        let ieee = Address::generate(&env);
        client.register_issuer(&asme);
        client.register_issuer(&ieee);

        let eng_asme = Address::generate(&env);
        let eng_ieee = Address::generate(&env);
        let hash1 = BytesN::from_array(&env, &[7u8; 32]);
        let hash2 = BytesN::from_array(&env, &[8u8; 32]);
        client.register_engineer(&eng_asme, &hash1, &asme, &31_536_000, &None);
        client.register_engineer(&eng_ieee, &hash2, &ieee, &31_536_000, &None);

        assert_eq!(client.verify_engineer(&eng_asme, &None::<Symbol>), CredentialStatus::Valid);
        assert_eq!(client.verify_engineer(&eng_ieee, &None::<Symbol>), CredentialStatus::Valid);

        // Revoking one issuer must only affect that issuer's engineer.
        client.revoke_issuer(&asme);
        assert_eq!(client.verify_engineer(&eng_asme, &None::<Symbol>), CredentialStatus::Revoked);
        assert_eq!(client.verify_engineer(&eng_ieee, &None::<Symbol>), CredentialStatus::Valid);
    }

    #[test]
    fn test_verify_engineer_rejects_untrusted_issuer() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _admin) = setup(&env);

        let issuer = Address::generate(&env);
        client.register_issuer(&issuer);

        let engineer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[9u8; 32]);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Valid);

        // Once the issuer is no longer trusted, verification must not be Valid.
        client.revoke_issuer(&issuer);
        assert_eq!(client.verify_engineer(&engineer, &None::<Symbol>), CredentialStatus::Revoked);
    }

    // --- Training record tests ---

    #[test]
    fn test_record_training_and_get_history() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let cred_hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &cred_hash, &issuer, &31_536_000);

        let cert_hash = BytesN::from_array(&env, &[9u8; 32]);
        let ts = env.ledger().timestamp();
        client.record_training(&engineer, &symbol_short!("SAFETY"), &ts, &cert_hash);

        let history = client.get_training_history(&engineer);
        assert_eq!(history.len(), 1);
        assert_eq!(history.get(0).unwrap().training_type, symbol_short!("SAFETY"));
        assert_eq!(history.get(0).unwrap().completion_date, ts);
        assert_eq!(history.get(0).unwrap().certificate_hash, cert_hash);
        assert_eq!(history.get(0).unwrap().issuer, issuer);
    }

    #[test]
    fn test_record_training_multiple_entries() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let cred_hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &cred_hash, &issuer, &31_536_000);

        client.record_training(&engineer, &symbol_short!("SAFETY"), &env.ledger().timestamp(), &BytesN::from_array(&env, &[1u8; 32]));
        client.record_training(&engineer, &symbol_short!("TECHNICAL"), &env.ledger().timestamp(), &BytesN::from_array(&env, &[2u8; 32]));
        client.record_training(&engineer, &symbol_short!("COMPLIANCE"), &env.ledger().timestamp(), &BytesN::from_array(&env, &[3u8; 32]));

        let history = client.get_training_history(&engineer);
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn test_get_training_history_empty() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let engineer = Address::generate(&env);
        let history = client.get_training_history(&engineer);
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn test_record_training_unknown_engineer_fails() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, _) = setup(&env);

        let unknown = Address::generate(&env);
        let cert_hash = BytesN::from_array(&env, &[1u8; 32]);
        let result = client.try_record_training(&unknown, &symbol_short!("SAFETY"), &env.ledger().timestamp(), &cert_hash);
        assert_eq!(
            result,
            Err(Ok(soroban_sdk::Error::from_contract_error(
                ContractError::EngineerNotFound as u32,
            ))),
        );
    }

    #[test]
    fn test_record_training_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let cred_hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &cred_hash, &issuer, &31_536_000);

        let cert_hash = BytesN::from_array(&env, &[5u8; 32]);
        let ts = env.ledger().timestamp();
        client.record_training(&engineer, &symbol_short!("SAFETY"), &ts, &cert_hash);

        let events = env.events().all();
        let (_, topics, data) = events.last().unwrap();
        use soroban_sdk::TryIntoVal;
        let t0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let t1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        assert_eq!(t0, symbol_short!("REC_TRAIN"));
        assert_eq!(t1, engineer);

        let (emitted_type, emitted_date, emitted_hash): (Symbol, u64, BytesN<32>) =
            data.try_into_val(&env).unwrap();
        assert_eq!(emitted_type, symbol_short!("SAFETY"));
        assert_eq!(emitted_date, ts);
        assert_eq!(emitted_hash, cert_hash);
    }

    #[test]
    fn test_specialization_hierarchy_and_matching() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let hvac = symbol_short!("HVAC");
        let heating = symbol_short!("HEATING");
        let cooling = symbol_short!("COOLING");
        client.add_specialization_hierarchy(&hvac, &heating);
        client.add_specialization_hierarchy(&hvac, &cooling);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.register_engineer(&engineer, &hash, &issuer);
        client.set_engineer_specialization(&engineer, &heating);

        let applicable = client.get_applicable_engineers(&hvac);
        assert!(applicable.contains(&engineer));

        let cooling_only = client.get_applicable_engineers(&cooling);
        assert!(!cooling_only.contains(&engineer));
    }

    #[test]
    fn test_submit_and_get_rating() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let reviewer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.register_engineer(&engineer, &hash, &issuer);
        client.authorize_reviewer(&reviewer);

        let feedback = Bytes::from_array(&env, &[1u8, 2u8]);
        client.submit_engineer_review(
            &reviewer,
            &engineer,
            &4,
            &feedback,
            &ReviewVisibility::Public,
        );

        let (average, count) = client.get_engineer_rating(&engineer);
        assert_eq!(average, 4);
        assert_eq!(count, 1);
        assert_eq!(client.get_reviewer_reputation(&reviewer), 1);
    }

    #[test]
    fn test_dispute_review_excludes_from_rating() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let reviewer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.register_engineer(&engineer, &hash, &issuer);
        client.authorize_reviewer(&reviewer);

        let feedback = Bytes::from_array(&env, &[1u8, 2u8]);
        client.submit_engineer_review(
            &reviewer,
            &engineer,
            &5,
            &feedback,
            &ReviewVisibility::PeersOnly,
        );
        client.dispute_review(&engineer, &reviewer);

        let (average, count) = client.get_engineer_rating(&engineer);
        assert_eq!(average, 0);
        assert_eq!(count, 0);
        assert_eq!(client.get_reviewer_reputation(&reviewer), 0);
    }

    #[test]
    #[should_panic(expected = "reviewer not authorized")]
    fn test_unauthorized_reviewer_rejected() {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(EngineerRegistry, ());
        let client = EngineerRegistryClient::new(&env, &contract_id);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let reviewer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);
        client.register_engineer(&engineer, &hash, &issuer);

        let feedback = Bytes::from_array(&env, &[1u8, 2u8]);
        client.submit_engineer_review(
            &reviewer,
            &engineer,
            &3,
            &feedback,
            &ReviewVisibility::Public,
        );
    }
}

    #[test]
    fn test_cancel_on_call_emits_event() {
        let env = Env::default();
        env.mock_all_auths();
        let (client, admin) = setup(&env);

        let engineer = Address::generate(&env);
        let issuer = Address::generate(&env);
        let hash = BytesN::from_array(&env, &[1u8; 32]);

        client.add_trusted_issuer(&admin, &issuer);
        client.register_engineer(&engineer, &hash, &issuer, &31_536_000, &None);

        // Add an on-call schedule
        let schedule_id = client.add_on_call(&engineer, &Region::NorthAmerica, &100, &200);

        // Cancel the on-call schedule
        client.cancel_on_call(&engineer, &Region::NorthAmerica, &schedule_id);

        // Verify the event was emitted
        use soroban_sdk::TryIntoVal;
        let events = env.events().all();
        
        // Find the CNCL_CALL event (should be the last event)
        let (_, topics, data) = events.last().unwrap();
        
        let topic0: Symbol = topics.get(0).unwrap().try_into_val(&env).unwrap();
        let topic1: Address = topics.get(1).unwrap().try_into_val(&env).unwrap();
        
        assert_eq!(topic0, symbol_short!("CNCL_CALL"));
        assert_eq!(topic1, engineer);
        
        // Verify event data contains schedule_id and region
        let event_schedule_id: u64 = data.get(0).unwrap().try_into_val(&env).unwrap();
        let event_region: Region = data.get(1).unwrap().try_into_val(&env).unwrap();
        
        assert_eq!(event_schedule_id, schedule_id);
        assert_eq!(event_region, Region::NorthAmerica);
    }
