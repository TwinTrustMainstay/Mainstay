//! Trusted timestamping for maintenance records.
//!
//! On-chain timestamps can be forged by whoever controls the submitting
//! account. This contract accepts a creation time only when a registered
//! timestamp authority (TSA) has signed it:
//!
//! * **Authorities.** The admin registers TSA Ed25519 public keys with a
//!   validity window. Authorities can be renewed and revoked. Every change is
//!   recorded in an append-only history.
//! * **Creation proof.** A TSA signs `TSA_DOMAIN || record_id || record_hash || timestamp`.
//!   `submit_timestamp` verifies the signature and stores the record with its
//!   signature, so `get_timestamped_record` proves when the record existed.
//! * **Expiry and renewal.** Each timestamp expires after the configured
//!   validity period. `renew_timestamp` extends it with a newer TSA signature
//!   over `RENEWAL_DOMAIN || ...`, so the chain of attestations stays verifiable.
//! * **Revocation.** If an authority is revoked, timestamps it issued at or
//!   after the revocation time are no longer valid.
//!
//! Integration with an external TSA runs off-chain. A relayer obtains the
//! authority's signed attestation (for example, by wrapping an RFC 3161 token
//! in a signing proxy), then submits it here. See `docs/timestamping.md`.

#![no_std]

#[cfg(test)]
mod test;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Bytes, BytesN, Env,
    Symbol, Vec,
};

/// Domain tag for creation attestations.
pub const TSA_DOMAIN: &[u8] = b"MAINSTAY-TSA-CREATE-V1";
/// Domain tag for renewal attestations. Keeping it separate stops a creation signature from being reused as a renewal.
pub const RENEWAL_DOMAIN: &[u8] = b"MAINSTAY-TSA-RENEW-V1";
/// Default timestamp validity (5 years).
pub const DEFAULT_RECORD_VALIDITY_SECS: u64 = 5 * 365 * 24 * 60 * 60;
/// Shortest validity an admin may set (1 year).
pub const MIN_RECORD_VALIDITY_SECS: u64 = 365 * 24 * 60 * 60;
/// Longest validity an admin may set (20 years).
pub const MAX_RECORD_VALIDITY_SECS: u64 = 20 * 365 * 24 * 60 * 60;
/// A TSA attestation may be at most this far ahead of the ledger clock.
pub const MAX_CLOCK_SKEW_SECS: u64 = 300;
/// Authority history entries retained for audit.
pub const MAX_HISTORY_ENTRIES: u32 = 200;
/// Longest signed attestation message: the longest domain tag plus `record_id`, `record_hash` and `timestamp`.
const MAX_MESSAGE_LEN: usize = 128;
/// Approximate ledgers per day at the ~5 s ledger close time.
const LEDGERS_PER_DAY: u32 = 17_280;
/// Instance storage is extended once its remaining TTL drops below this (7 days).
const INSTANCE_TTL_THRESHOLD: u32 = 7 * LEDGERS_PER_DAY;
/// Instance storage TTL after each extension (30 days).
const INSTANCE_TTL_EXTEND_TO: u32 = 30 * LEDGERS_PER_DAY;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    UnauthorizedAdmin = 3,
    /// No authority is registered under this key.
    AuthorityNotFound = 4,
    /// An authority with this key is already registered (including revoked ones).
    AuthorityAlreadyExists = 5,
    /// The authority has been revoked and can no longer issue timestamps.
    AuthorityRevoked = 6,
    /// The attestation's time is past the authority's validity window.
    AuthorityExpired = 7,
    /// A timestamp is already recorded for this record id.
    RecordExists = 8,
    RecordNotFound = 9,
    /// The attested time is further ahead of the ledger clock than `MAX_CLOCK_SKEW_SECS`.
    FutureTimestamp = 10,
    /// A renewal's time is not later than the record's latest timestamp.
    StaleRenewal = 11,
    /// The record's validity has passed, so it can no longer be renewed.
    RecordExpired = 12,
    /// Validity period is outside the allowed bounds.
    InvalidValidity = 13,
    /// The authority.s validity end is not in the future.
    InvalidAuthorityValidity = 14,
    /// The authority history has reached `MAX_HISTORY_ENTRIES`.
    HistoryFull = 15,
    /// A revocation cannot take effect in the future.
    InvalidRevocationTime = 16,
    /// A renewal was signed by an authority other than the one that created the record.
    AuthorityMismatch = 17,
    /// The attestation's Ed25519 signature does not verify against the authority key.
    InvalidSignature = 18,
    /// The stored record validity is missing, for example because instance storage expired.
    /// Records are not given the default validity in its place.
    RecordValidityMissing = 19,
    /// Only a revoked authority can be reinstated.
    AuthorityNotRevoked = 20,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Authority {
    pub key: BytesN<32>,
    pub added_at: u64,
    /// Attestations with a time after this are rejected.
    pub valid_until: u64,
    /// Set by revocation. Attestations to a time at or after this are refused, and
    /// timestamps earlier than it stay acceptable. The admin may backdate this to when a key was compromised.
    pub revoked_at: Option<u64>,
}

/// A period during which an authority was revoked and then reinstated. Times in
/// `[from, until)` stay refused even after the key is back in service.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevokedWindow {
    pub from: u64,
    pub until: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorityEvent {
    pub key: BytesN<32>,
    /// `added`, `renewed`, `revoked`, or `reinstate`.
    pub action: Symbol,
    pub at: u64,
    pub valid_until: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimestampedRecord {
    pub record_id: u64,
    pub record_hash: BytesN<32>,
    /// The creation time, attested by `authority`. This never changes.
    pub created_at: u64,
    pub authority: BytesN<32>,
    pub creation_signature: BytesN<64>,
    /// The latest attested time. Equals `created_at` until the record is renewed.
    pub last_timestamp: u64,
    pub renewal_count: u32,
    /// Signature of the latest renewal, if any.
    pub renewal_signature: Option<BytesN<64>>,
    pub expires_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
enum DataKey {
    Admin,
    RecordValidity,
    Authority(BytesN<32>),
    History,
    Record(u64),
    /// Closed revoked periods of an authority, recorded when it is reinstated.
    Reinstated(BytesN<32>),
}

/// Keeps instance storage (admin, record validity) alive. Called on admin writes
/// and on submissions, so the stored validity cannot expire while the contract is in use.
fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_EXTEND_TO);
}

fn require_admin(env: &Env, admin: &Address) -> Result<(), ContractError> {
    let stored: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(ContractError::NotInitialized)?;
    admin.require_auth();
    if *admin != stored {
        return Err(ContractError::UnauthorizedAdmin);
    }
    bump_instance(env);
    Ok(())
}

/// The validity period applied to new and renewed records. It is set in
/// `initialize`, so a missing value means instance storage has lapsed. An error is
/// returned rather than the default, so records are never given a validity the admin did not set.
fn record_validity(env: &Env) -> Result<u64, ContractError> {
    env.storage()
        .instance()
        .get(&DataKey::RecordValidity)
        .ok_or(ContractError::RecordValidityMissing)
}

fn load_authority(env: &Env, key: &BytesN<32>) -> Result<Authority, ContractError> {
    env.storage()
        .persistent()
        .get(&DataKey::Authority(key.clone()))
        .ok_or(ContractError::AuthorityNotFound)
}

fn append_history(env: &Env, event: AuthorityEvent) -> Result<(), ContractError> {
    let mut history: Vec<AuthorityEvent> = env
        .storage()
        .persistent()
        .get(&DataKey::History)
        .unwrap_or(Vec::new(env));
    if history.len() >= MAX_HISTORY_ENTRIES {
        return Err(ContractError::HistoryFull);
    }
    history.push_back(event);
    env.storage().persistent().set(&DataKey::History, &history);
    Ok(())
}

/// Verifies an Ed25519 signature over `msg` without trapping.
///
/// The host `ed25519_verify` aborts the invocation on a bad signature, so it
/// cannot report a typed result. This check runs in software and returns `false`
/// for any signature or key that does not verify.
fn ed25519_verifies(msg: &Bytes, public_key: &BytesN<32>, signature: &BytesN<64>) -> bool {
    let len = msg.len() as usize;
    if len > MAX_MESSAGE_LEN {
        return false;
    }
    let mut buf = [0u8; MAX_MESSAGE_LEN];
    msg.copy_into_slice(&mut buf[..len]);
    let Ok(key) = VerifyingKey::from_bytes(&public_key.to_array()) else {
        return false;
    };
    let sig = Signature::from_bytes(&signature.to_array());
    key.verify(&buf[..len], &sig).is_ok()
}

/// Builds the signed message: `domain || record_id (8 bytes BE) || record_hash || timestamp (8 bytes BE)`.
fn attestation_message(
    env: &Env,
    domain: &[u8],
    record_id: u64,
    record_hash: &BytesN<32>,
    timestamp: u64,
) -> Bytes {
    let mut msg = Bytes::from_slice(env, domain);
    msg.append(&Bytes::from_slice(env, &record_id.to_be_bytes()));
    msg.append(&Bytes::from_array(env, &record_hash.to_array()));
    msg.append(&Bytes::from_slice(env, &timestamp.to_be_bytes()));
    msg
}

/// True if `authority` may not attest to `timestamp`. That is the case from its
/// current `revoked_at` onward, and inside any period it was revoked for before being
/// reinstated. Earlier times stay acceptable.
fn in_revoked_window(env: &Env, authority: &Authority, timestamp: u64) -> bool {
    if let Some(revoked_at) = authority.revoked_at {
        if timestamp >= revoked_at {
            return true;
        }
    }
    let windows: Vec<RevokedWindow> = env
        .storage()
        .persistent()
        .get(&DataKey::Reinstated(authority.key.clone()))
        .unwrap_or(Vec::new(env));
    windows
        .iter()
        .any(|w| w.from <= timestamp && timestamp < w.until)
}

/// Checks that `authority` may attest to, or renew a record to, `timestamp` at ledger time `now`.
/// Both creation and renewal use the revocation window, so a revoked authority cannot
/// extend a record into the period it was revoked for.
fn check_authority_window(
    env: &Env,
    authority: &Authority,
    timestamp: u64,
    now: u64,
) -> Result<(), ContractError> {
    if in_revoked_window(env, authority, timestamp) {
        return Err(ContractError::AuthorityRevoked);
    }
    check_time_window(authority, timestamp, now)
}

fn check_time_window(authority: &Authority, timestamp: u64, now: u64) -> Result<(), ContractError> {
    if timestamp > authority.valid_until {
        return Err(ContractError::AuthorityExpired);
    }
    if timestamp > now.saturating_add(MAX_CLOCK_SKEW_SECS) {
        return Err(ContractError::FutureTimestamp);
    }
    Ok(())
}

#[contract]
pub struct Timestamping;

#[contractimpl]
impl Timestamping {
    /// One-time setup. The admin manages authorities and the validity period.
    pub fn initialize(env: Env, admin: Address) -> Result<(), ContractError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(ContractError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::RecordValidity, &DEFAULT_RECORD_VALIDITY_SECS);
        bump_instance(&env);
        Ok(())
    }

    /// Sets how long a timestamp stays valid before it must be renewed. Admin only.
    pub fn set_record_validity(env: Env, admin: Address, secs: u64) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        if !(MIN_RECORD_VALIDITY_SECS..=MAX_RECORD_VALIDITY_SECS).contains(&secs) {
            return Err(ContractError::InvalidValidity);
        }
        env.storage()
            .instance()
            .set(&DataKey::RecordValidity, &secs);
        Ok(())
    }

    /// Returns the validity period applied to records. Errors with
    /// `RecordValidityMissing` if it is no longer stored.
    pub fn get_record_validity(env: Env) -> Result<u64, ContractError> {
        record_validity(&env)
    }

    /// Registers a TSA Ed25519 key valid until `valid_until`. Admin only.
    /// A revoked key cannot be re-registered.
    pub fn add_authority(
        env: Env,
        admin: Address,
        key: BytesN<32>,
        valid_until: u64,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        let now = env.ledger().timestamp();
        if valid_until <= now {
            return Err(ContractError::InvalidAuthorityValidity);
        }
        let key_id = DataKey::Authority(key.clone());
        if env.storage().persistent().has(&key_id) {
            return Err(ContractError::AuthorityAlreadyExists);
        }
        let authority = Authority {
            key: key.clone(),
            added_at: now,
            valid_until,
            revoked_at: None,
        };
        env.storage().persistent().set(&key_id, &authority);
        append_history(
            &env,
            AuthorityEvent {
                key: key.clone(),
                action: symbol_short!("added"),
                at: now,
                valid_until,
            },
        )?;
        env.events().publish((symbol_short!("TSA_ADD"),), key);
        Ok(())
    }

    /// Extends an active authority's validity. Admin only.
    pub fn renew_authority(
        env: Env,
        admin: Address,
        key: BytesN<32>,
        valid_until: u64,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        let now = env.ledger().timestamp();
        let mut authority = load_authority(&env, &key)?;
        if authority.revoked_at.is_some() {
            return Err(ContractError::AuthorityRevoked);
        }
        if valid_until <= now {
            return Err(ContractError::InvalidAuthorityValidity);
        }
        authority.valid_until = valid_until;
        env.storage()
            .persistent()
            .set(&DataKey::Authority(key.clone()), &authority);
        append_history(
            &env,
            AuthorityEvent {
                key: key.clone(),
                action: symbol_short!("renewed"),
                at: now,
                valid_until,
            },
        )?;
        env.events().publish((symbol_short!("TSA_REN"),), key);
        Ok(())
    }

    /// Revokes an authority from `effective_from`. Timestamps it issued at or after
    /// that time become invalid, and it cannot attest to any time at or after it.
    /// Earlier times remain acceptable. `effective_from` may be in the past (for a key
    /// compromised earlier), but not the future. Admin only.
    pub fn revoke_authority(
        env: Env,
        admin: Address,
        key: BytesN<32>,
        effective_from: u64,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        let now = env.ledger().timestamp();
        if effective_from > now {
            return Err(ContractError::InvalidRevocationTime);
        }
        let mut authority = load_authority(&env, &key)?;
        if authority.revoked_at.is_some() {
            return Err(ContractError::AuthorityRevoked);
        }
        authority.revoked_at = Some(effective_from);
        env.storage()
            .persistent()
            .set(&DataKey::Authority(key.clone()), &authority);
        append_history(
            &env,
            AuthorityEvent {
                key: key.clone(),
                action: symbol_short!("revoked"),
                at: now,
                valid_until: authority.valid_until,
            },
        )?;
        env.events().publish((symbol_short!("TSA_REV"),), key);
        Ok(())
    }

    /// Reinstates a revoked authority, valid until `valid_until`. Admin only.
    ///
    /// Policy: timestamps the authority attested to during its revoked period
    /// (from its `revoked_at` up to the moment of reinstatement) stay invalid. So a
    /// compromised key cannot have forged times revived by reinstating it. The key
    /// can attest to other times again. The reinstatement is recorded in the history
    /// with the `reinstate` action.
    pub fn reactivate_authority(
        env: Env,
        admin: Address,
        key: BytesN<32>,
        valid_until: u64,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        let now = env.ledger().timestamp();
        let mut authority = load_authority(&env, &key)?;
        let revoked_at = authority
            .revoked_at
            .ok_or(ContractError::AuthorityNotRevoked)?;
        if valid_until <= now {
            return Err(ContractError::InvalidAuthorityValidity);
        }

        let window_key = DataKey::Reinstated(key.clone());
        let mut windows: Vec<RevokedWindow> = env
            .storage()
            .persistent()
            .get(&window_key)
            .unwrap_or(Vec::new(&env));
        windows.push_back(RevokedWindow {
            from: revoked_at,
            until: now,
        });
        env.storage().persistent().set(&window_key, &windows);

        authority.revoked_at = None;
        authority.valid_until = valid_until;
        env.storage()
            .persistent()
            .set(&DataKey::Authority(key.clone()), &authority);
        append_history(
            &env,
            AuthorityEvent {
                key: key.clone(),
                action: symbol_short!("reinstate"),
                at: now,
                valid_until,
            },
        )?;
        env.events().publish((symbol_short!("TSA_RST"),), key);
        Ok(())
    }

    pub fn get_authority(env: Env, key: BytesN<32>) -> Result<Authority, ContractError> {
        load_authority(&env, &key)
    }

    /// Full authority change history, oldest first.
    pub fn get_authority_history(env: Env) -> Vec<AuthorityEvent> {
        env.storage()
            .persistent()
            .get(&DataKey::History)
            .unwrap_or(Vec::new(&env))
    }

    /// Records a creation time for `record_id`, attested by `authority`.
    ///
    /// `signature` must be the authority's Ed25519 signature over the creation
    /// message. The host traps if the signature is invalid.
    pub fn submit_timestamp(
        env: Env,
        record_id: u64,
        record_hash: BytesN<32>,
        timestamp: u64,
        authority: BytesN<32>,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        let record_key = DataKey::Record(record_id);
        if env.storage().persistent().has(&record_key) {
            return Err(ContractError::RecordExists);
        }
        let auth = load_authority(&env, &authority)?;
        let now = env.ledger().timestamp();
        check_authority_window(&env, &auth, timestamp, now)?;

        let msg = attestation_message(&env, TSA_DOMAIN, record_id, &record_hash, timestamp);
        if !ed25519_verifies(&msg, &authority, &signature) {
            return Err(ContractError::InvalidSignature);
        }
        let validity = record_validity(&env)?;
        bump_instance(&env);

        let record = TimestampedRecord {
            record_id,
            record_hash,
            created_at: timestamp,
            authority,
            creation_signature: signature,
            last_timestamp: timestamp,
            renewal_count: 0,
            renewal_signature: None,
            expires_at: timestamp + validity,
        };
        env.storage().persistent().set(&record_key, &record);
        env.events()
            .publish((symbol_short!("TS_NEW"), record_id), timestamp);
        Ok(())
    }

    /// Extends a record with a later attestation from the authority that created
    /// it. The record must not have expired, and the new time must be later than
    /// `last_timestamp`. A renewal signed by any other authority is rejected with
    /// `AuthorityMismatch`. If that authority has been revoked, the renewal time
    /// must be before `revoked_at`.
    pub fn renew_timestamp(
        env: Env,
        record_id: u64,
        timestamp: u64,
        authority: BytesN<32>,
        signature: BytesN<64>,
    ) -> Result<(), ContractError> {
        let record_key = DataKey::Record(record_id);
        let mut record: TimestampedRecord = env
            .storage()
            .persistent()
            .get(&record_key)
            .ok_or(ContractError::RecordNotFound)?;
        if authority != record.authority {
            return Err(ContractError::AuthorityMismatch);
        }
        let now = env.ledger().timestamp();
        if now >= record.expires_at {
            return Err(ContractError::RecordExpired);
        }
        if timestamp <= record.last_timestamp {
            return Err(ContractError::StaleRenewal);
        }
        let auth = load_authority(&env, &authority)?;
        check_authority_window(&env, &auth, timestamp, now)?;

        let msg = attestation_message(
            &env,
            RENEWAL_DOMAIN,
            record_id,
            &record.record_hash,
            timestamp,
        );
        if !ed25519_verifies(&msg, &authority, &signature) {
            return Err(ContractError::InvalidSignature);
        }
        let validity = record_validity(&env)?;
        bump_instance(&env);

        record.last_timestamp = timestamp;
        record.renewal_count += 1;
        record.renewal_signature = Some(signature);
        record.expires_at = timestamp + validity;
        env.storage().persistent().set(&record_key, &record);
        env.events()
            .publish((symbol_short!("TS_REN"), record_id), timestamp);
        Ok(())
    }

    /// Returns the stored record, including the creation attestation.
    pub fn get_timestamped_record(
        env: Env,
        record_id: u64,
    ) -> Result<TimestampedRecord, ContractError> {
        env.storage()
            .persistent()
            .get(&DataKey::Record(record_id))
            .ok_or(ContractError::RecordNotFound)
    }

    /// Re-checks the stored creation signature, and the renewal signature if
    /// present, against the authority key. Returns `false` if either does not
    /// verify, so a tampered record is reported rather than trapping the caller.
    pub fn verify_timestamp_signature(env: Env, record_id: u64) -> Result<bool, ContractError> {
        let record: TimestampedRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Record(record_id))
            .ok_or(ContractError::RecordNotFound)?;
        let creation = attestation_message(
            &env,
            TSA_DOMAIN,
            record_id,
            &record.record_hash,
            record.created_at,
        );
        if !ed25519_verifies(&creation, &record.authority, &record.creation_signature) {
            return Ok(false);
        }
        if let Some(sig) = record.renewal_signature.clone() {
            let renewal = attestation_message(
                &env,
                RENEWAL_DOMAIN,
                record_id,
                &record.record_hash,
                record.last_timestamp,
            );
            if !ed25519_verifies(&renewal, &record.authority, &sig) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// True if the record is inside its validity period and was not issued by an
    /// authority revoked before its latest timestamp.
    pub fn is_timestamp_valid(env: Env, record_id: u64) -> Result<bool, ContractError> {
        let record: TimestampedRecord = env
            .storage()
            .persistent()
            .get(&DataKey::Record(record_id))
            .ok_or(ContractError::RecordNotFound)?;
        let now = env.ledger().timestamp();
        if now >= record.expires_at {
            return Ok(false);
        }
        let auth = load_authority(&env, &record.authority)?;
        Ok(!in_revoked_window(&env, &auth, record.last_timestamp))
    }
}
