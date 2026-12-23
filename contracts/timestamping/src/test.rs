extern crate std;

use crate::{
    Authority, ContractError, DataKey, Timestamping, TimestampingClient, TimestampedRecord,
    DEFAULT_MAX_AUTHORITY_TERM_SECS,
    DEFAULT_PRUNE_GRACE_SECS, DEFAULT_RECORD_VALIDITY_SECS, MAX_AUTHORITY_TERM_SECS,
    MAX_CLOCK_SKEW_SECS, MAX_HISTORY_ENTRIES, MAX_PRUNE_GRACE_SECS, MAX_RENEWALS_PER_RECORD,
    MIN_AUTHORITY_TERM_SECS, MIN_PRUNE_GRACE_SECS, RENEWAL_DOMAIN, TSA_DOMAIN, TTL_TARGET,
};
use ed25519_dalek::{Signer, SigningKey};
use soroban_sdk::xdr::{FromXdr, ToXdr};
use soroban_sdk::testutils::storage::Persistent as _;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::{contracttype, symbol_short, Address, BytesN, Env};

const NOW: u64 = 1_800_000_000;
const TEN_YEARS: u64 = 10 * 365 * 24 * 60 * 60;
const ONE_YEAR: u64 = 365 * 24 * 60 * 60;

struct Ctx {
    env: Env,
    id: Address,
    admin: Address,
    tsa: SigningKey,
    tsa_pub: BytesN<32>,
}

fn setup() -> Ctx {
    setup_with_min_persistent_ttl(None)
}

/// Like `setup`, but with a ledger minimum persistent TTL. Entries created during
/// setup (the authority) get this TTL, so instance expiry can be tested on its own.
fn setup_with_min_persistent_ttl(min_persistent_ttl: Option<u32>) -> Ctx {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| {
        l.timestamp = NOW;
        if let Some(ttl) = min_persistent_ttl {
            l.min_persistent_entry_ttl = ttl;
        }
    });
    let id = env.register(Timestamping, ());
    let admin = Address::generate(&env);
    let client = TimestampingClient::new(&env, &id);
    client.initialize(&admin);

    let tsa = SigningKey::from_bytes(&[7u8; 32]);
    let tsa_pub = BytesN::from_array(&env, &tsa.verifying_key().to_bytes());
    client.add_authority(&admin, &tsa_pub, &(NOW + TEN_YEARS));
    Ctx {
        env,
        id,
        admin,
        tsa,
        tsa_pub,
    }
}

/// Builds the creation-attestation message exactly as the contract does.
fn message(domain: &[u8], record_id: u64, hash: &[u8; 32], ts: u64) -> std::vec::Vec<u8> {
    let mut m = domain.to_vec();
    m.extend_from_slice(&record_id.to_be_bytes());
    m.extend_from_slice(hash);
    m.extend_from_slice(&ts.to_be_bytes());
    m
}

fn sign(
    tsa: &SigningKey,
    env: &Env,
    domain: &[u8],
    id: u64,
    hash: &[u8; 32],
    ts: u64,
) -> BytesN<64> {
    let sig = tsa.sign(&message(domain, id, hash, ts)).to_bytes();
    BytesN::from_array(env, &sig)
}

#[test]
fn creation_attestation_is_stored_and_verifiable() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [1u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 42, &hash, NOW - 60);

    client.submit_timestamp(&42, &hash_b, &(NOW - 60), &c.tsa_pub, &sig);

    let rec = client.get_timestamped_record(&42);
    assert_eq!(rec.created_at, NOW - 60);
    assert_eq!(rec.last_timestamp, NOW - 60);
    assert_eq!(rec.renewal_count, 0);
    assert_eq!(rec.expires_at, NOW - 60 + DEFAULT_RECORD_VALIDITY_SECS);
    assert_eq!(rec.authority, c.tsa_pub);
    assert!(client.verify_timestamp_signature(&42));
    assert!(client.is_timestamp_valid(&42));
}

#[test]
fn rejects_unknown_authority_duplicate_and_future_timestamps() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [2u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    let rogue = SigningKey::from_bytes(&[9u8; 32]);
    let rogue_pub = BytesN::from_array(&c.env, &rogue.verifying_key().to_bytes());
    let sig = sign(&rogue, &c.env, TSA_DOMAIN, 1, &hash, NOW);
    assert_eq!(
        client.try_submit_timestamp(&1, &hash_b, &NOW, &rogue_pub, &sig),
        Err(Ok(ContractError::AuthorityNotFound))
    );

    let future = NOW + MAX_CLOCK_SKEW_SECS + 1;
    let sig_f = sign(&c.tsa, &c.env, TSA_DOMAIN, 1, &hash, future);
    assert_eq!(
        client.try_submit_timestamp(&1, &hash_b, &future, &c.tsa_pub, &sig_f),
        Err(Ok(ContractError::FutureTimestamp))
    );

    let sig_ok = sign(&c.tsa, &c.env, TSA_DOMAIN, 1, &hash, NOW);
    client.submit_timestamp(&1, &hash_b, &NOW, &c.tsa_pub, &sig_ok);
    assert_eq!(
        client.try_submit_timestamp(&1, &hash_b, &NOW, &c.tsa_pub, &sig_ok),
        Err(Ok(ContractError::RecordExists))
    );
}

#[test]
fn rejects_signature_from_another_key_or_wrong_domain() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [3u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    // Signed by a key that is not the authority's: the host traps.
    let other = SigningKey::from_bytes(&[8u8; 32]);
    let bad = sign(&other, &c.env, TSA_DOMAIN, 5, &hash, NOW);
    assert!(client
        .try_submit_timestamp(&5, &hash_b, &NOW, &c.tsa_pub, &bad)
        .is_err());

    // A renewal-domain signature is not accepted as a creation attestation.
    let renewal_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 5, &hash, NOW);
    assert!(client
        .try_submit_timestamp(&5, &hash_b, &NOW, &c.tsa_pub, &renewal_sig)
        .is_err());
}

#[test]
fn authority_expiry_blocks_new_attestations() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [4u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let short = BytesN::from_array(&c.env, &[11u8; 32]);
    let short_key = SigningKey::from_bytes(&[11u8; 32]);
    let until = NOW + 100;
    client.add_authority(&c.admin, &short, &until);

    let sig = sign(&short_key, &c.env, TSA_DOMAIN, 2, &hash, until + 1);
    c.env.ledger().with_mut(|l| l.timestamp = until + 1);
    assert_eq!(
        client.try_submit_timestamp(&2, &hash_b, &(until + 1), &short, &sig),
        Err(Ok(ContractError::AuthorityExpired))
    );
}

#[test]
fn renewal_extends_expiry_and_keeps_creation_time() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [5u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let created = NOW;
    client.submit_timestamp(
        &7,
        &hash_b,
        &created,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 7, &hash, created),
    );

    // Renew after one year, with a newer attested time.
    let later = created + ONE_YEAR;
    c.env.ledger().with_mut(|l| l.timestamp = later);
    let renew_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 7, &hash, later);
    client.renew_timestamp(&7, &later, &c.tsa_pub, &renew_sig);

    let rec = client.get_timestamped_record(&7);
    assert_eq!(rec.created_at, created);
    assert_eq!(rec.last_timestamp, later);
    assert_eq!(rec.renewal_count, 1);
    assert_eq!(rec.expires_at, later + DEFAULT_RECORD_VALIDITY_SECS);
    assert!(client.verify_timestamp_signature(&7));

    // A renewal that is not later than the last timestamp is rejected.
    let stale_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 7, &hash, later);
    assert_eq!(
        client.try_renew_timestamp(&7, &later, &c.tsa_pub, &stale_sig),
        Err(Ok(ContractError::StaleRenewal))
    );
}

#[test]
fn expired_record_cannot_be_renewed_and_reports_invalid() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [6u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    client.submit_timestamp(
        &8,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 8, &hash, NOW),
    );

    let after_expiry = NOW + DEFAULT_RECORD_VALIDITY_SECS;
    c.env.ledger().with_mut(|l| l.timestamp = after_expiry);
    assert!(!client.is_timestamp_valid(&8));
    let renew_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 8, &hash, after_expiry);
    assert_eq!(
        client.try_renew_timestamp(&8, &after_expiry, &c.tsa_pub, &renew_sig),
        Err(Ok(ContractError::RecordExpired))
    );
}

#[test]
fn revocation_invalidates_timestamps_from_its_effective_time() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [7u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let issued = NOW - 1000;
    client.submit_timestamp(
        &9,
        &hash_b,
        &issued,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 9, &hash, issued),
    );
    assert!(client.is_timestamp_valid(&9));

    // Revoke as of before the record's time, as if the key was compromised earlier.
    client.revoke_authority(&c.admin, &c.tsa_pub, &(NOW - 2000));
    assert!(!client.is_timestamp_valid(&9));

    // A revoked authority cannot issue anything new.
    let hash2 = [8u8; 32];
    let hash2_b = BytesN::from_array(&c.env, &hash2);
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 10, &hash2, NOW);
    assert_eq!(
        client.try_submit_timestamp(&10, &hash2_b, &NOW, &c.tsa_pub, &sig),
        Err(Ok(ContractError::AuthorityRevoked))
    );
}

/// Issue #2101: `revoke_authority` takes effect from `effective_from`. Attestations
/// timestamped before it must still be accepted after the revocation is recorded,
/// both for new records and for renewals.
#[test]
fn backdated_attestations_before_effective_from_are_accepted() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [15u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    // Record 30 is timestamped and submitted before the revocation.
    let issued = NOW - 1000;
    client.submit_timestamp(
        &30,
        &hash_b,
        &issued,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 30, &hash, issued),
    );

    // The key is revoked as of NOW - 500, after `issued`.
    let effective_from = NOW - 500;
    client.revoke_authority(&c.admin, &c.tsa_pub, &effective_from);
    assert!(client.is_timestamp_valid(&30));

    // A back-dated attestation before effective_from is still accepted.
    let backdated = NOW - 800;
    let backdated_sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 31, &hash, backdated);
    client.submit_timestamp(&31, &hash_b, &backdated, &c.tsa_pub, &backdated_sig);
    assert_eq!(client.get_timestamped_record(&31).created_at, backdated);
    assert!(client.is_timestamp_valid(&31));

    // Renewing record 30 with a time before effective_from is also accepted.
    let renewed = NOW - 600;
    let renew_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 30, &hash, renewed);
    client.renew_timestamp(&30, &renewed, &c.tsa_pub, &renew_sig);
    assert_eq!(client.get_timestamped_record(&30).last_timestamp, renewed);
    assert!(client.is_timestamp_valid(&30));

    // A time at or after effective_from is still refused.
    let at_revocation = effective_from;
    let late_sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 32, &hash, at_revocation);
    assert_eq!(
        client.try_submit_timestamp(&32, &hash_b, &at_revocation, &c.tsa_pub, &late_sig),
        Err(Ok(ContractError::AuthorityRevoked))
    );
}

#[test]
fn revocation_cannot_be_in_the_future_and_later_timestamps_survive() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    assert_eq!(
        client.try_revoke_authority(&c.admin, &c.tsa_pub, &(NOW + 1)),
        Err(Ok(ContractError::InvalidRevocationTime))
    );

    let hash = [9u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let earlier = NOW - 10;
    client.submit_timestamp(
        &11,
        &hash_b,
        &earlier,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 11, &hash, earlier),
    );
    // Revoking from now on leaves the earlier timestamp valid.
    client.revoke_authority(&c.admin, &c.tsa_pub, &NOW);
    assert!(client.is_timestamp_valid(&11));
}

#[test]
fn authority_history_records_every_change() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    client.renew_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS));
    client.revoke_authority(&c.admin, &c.tsa_pub, &NOW);

    let history = client.get_authority_history();
    assert_eq!(history.len(), 3);
    assert_eq!(history.get(0).unwrap().action, symbol_short!("added"));
    assert_eq!(history.get(1).unwrap().action, symbol_short!("renewed"));
    assert_eq!(history.get(2).unwrap().action, symbol_short!("revoked"));
    assert_eq!(client.get_authority(&c.tsa_pub).revoked_at, Some(NOW));

    // A revoked key cannot be re-registered.
    assert_eq!(
        client.try_add_authority(&c.admin, &c.tsa_pub, &(NOW + ONE_YEAR)),
        Err(Ok(ContractError::AuthorityAlreadyExists))
    );
}

/// Issue #2103: a revoked key can be reinstated. Timestamps it attested during its
/// revoked period stay invalid, so reinstating a compromised key does not revive
/// forged times. Times outside that period are accepted again.
#[test]
fn reinstated_authority_keeps_compromised_window_closed() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);

    // A legitimate record from before the compromise.
    let hash = [19u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let legit = NOW - 2000;
    client.submit_timestamp(
        &60,
        &hash_b,
        &legit,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 60, &hash, legit),
    );

    // A forged record at NOW - 500, then the key is revoked from NOW - 1000.
    let forged = NOW - 500;
    client.submit_timestamp(
        &61,
        &hash_b,
        &forged,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 61, &hash, forged),
    );
    let compromised_from = NOW - 1000;
    client.revoke_authority(&c.admin, &c.tsa_pub, &compromised_from);
    assert!(!client.is_timestamp_valid(&61));

    // Reinstate the key. The compromised period stays closed.
    client.reactivate_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS));
    let auth = client.get_authority(&c.tsa_pub);
    assert_eq!(auth.revoked_at, None);
    assert_eq!(auth.valid_until, NOW + TEN_YEARS);
    assert!(
        client.is_timestamp_valid(&60),
        "pre-compromise record lost validity"
    );
    assert!(
        !client.is_timestamp_valid(&61),
        "reinstatement revived a forged timestamp"
    );

    // The key cannot attest to a time inside the closed window...
    let inside = NOW - 700;
    let inside_sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 62, &hash, inside);
    assert_eq!(
        client.try_submit_timestamp(&62, &hash_b, &inside, &c.tsa_pub, &inside_sig),
        Err(Ok(ContractError::AuthorityRevoked))
    );

    // ...but can attest to a time after the closed window again.
    let after = NOW;
    let after_sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 63, &hash, after);
    client.submit_timestamp(&63, &hash_b, &after, &c.tsa_pub, &after_sig);
    assert!(client.is_timestamp_valid(&63));

    // The reinstatement is in the history.
    let history = client.get_authority_history();
    let last = history.get(history.len() - 1).unwrap();
    assert_eq!(last.action, symbol_short!("reinstate"));
    assert_eq!(last.valid_until, NOW + TEN_YEARS);
}

/// Issue #2103: only a revoked authority can be reinstated, and reinstatement needs
/// a validity end in the future.
#[test]
fn reactivate_requires_revoked_authority_and_future_validity() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    assert_eq!(
        client.try_reactivate_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS)),
        Err(Ok(ContractError::AuthorityNotRevoked))
    );

    client.revoke_authority(&c.admin, &c.tsa_pub, &NOW);
    assert_eq!(
        client.try_reactivate_authority(&c.admin, &c.tsa_pub, &NOW),
        Err(Ok(ContractError::InvalidAuthorityValidity))
    );

    let stranger = Address::generate(&c.env);
    assert_eq!(
        client.try_reactivate_authority(&stranger, &c.tsa_pub, &(NOW + TEN_YEARS)),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );

    // A reinstated key can be revoked again.
    client.reactivate_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS));
    client.revoke_authority(&c.admin, &c.tsa_pub, &NOW);
    assert_eq!(
        client.try_reactivate_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS)),
        Ok(Ok(()))
    );
}

#[test]
fn validity_bounds_and_admin_only_changes() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    assert_eq!(
        client.try_set_record_validity(&c.admin, &1),
        Err(Ok(ContractError::InvalidValidity))
    );
    client.set_record_validity(&c.admin, &ONE_YEAR);
    assert_eq!(client.get_record_validity(), ONE_YEAR);

    let stranger = Address::generate(&c.env);
    assert_eq!(
        client.try_set_record_validity(&stranger, &ONE_YEAR),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );
    assert_eq!(
        client.try_add_authority(&stranger, &c.tsa_pub, &(NOW + ONE_YEAR)),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );
}

/// Issue #2104: the history is capped, but authority changes must keep working
/// once it is full. Revocation in particular must always succeed.
#[test]
fn history_is_bounded_and_revocation_succeeds_when_full() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    // The setup already logged one event. Push well past the cap.
    for _ in 0..MAX_HISTORY_ENTRIES + 10 {
        client.renew_authority(&c.admin, &c.tsa_pub, &(NOW + TEN_YEARS));
    }
    let history = client.get_authority_history();
    assert_eq!(history.len(), MAX_HISTORY_ENTRIES);
    assert_eq!(
        history.get(history.len() - 1).unwrap().action,
        symbol_short!("renewed")
    );

    // Emergency revocation must not be blocked by history growth.
    client.revoke_authority(&c.admin, &c.tsa_pub, &NOW);
    assert_eq!(client.get_authority(&c.tsa_pub).revoked_at, Some(NOW));
    let history = client.get_authority_history();
    assert_eq!(history.len(), MAX_HISTORY_ENTRIES);
    assert_eq!(
        history.get(history.len() - 1).unwrap().action,
        symbol_short!("revoked")
    );

    // Adding a new authority also still works once the history is full.
    let fresh = BytesN::from_array(&c.env, &[21u8; 32]);
    client.add_authority(&c.admin, &fresh, &(NOW + TEN_YEARS));
    assert!(client.try_get_authority(&fresh).is_ok());
}

/// Issue #2105: an all-zero hash is a placeholder, not content, so it is rejected.
#[test]
fn all_zero_record_hash_is_rejected() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let zero = [0u8; 32];
    let zero_b = BytesN::from_array(&c.env, &zero);
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 20, &zero, NOW);
    assert_eq!(
        client.try_submit_timestamp(&20, &zero_b, &NOW, &c.tsa_pub, &sig),
        Err(Ok(ContractError::InvalidRecordHash))
    );
    assert!(client.try_get_timestamped_record(&20).is_err());

    // Boundary: a hash with a single non-zero byte is accepted.
    let mut almost = [0u8; 32];
    almost[31] = 1;
    let almost_b = BytesN::from_array(&c.env, &almost);
    let sig_ok = sign(&c.tsa, &c.env, TSA_DOMAIN, 20, &almost, NOW);
    client.submit_timestamp(&20, &almost_b, &NOW, &c.tsa_pub, &sig_ok);
    assert!(client.is_timestamp_valid(&20));
}

/// Issue #2106: every renewal is kept with its authority and time, not overwritten.
#[test]
fn renewal_history_keeps_every_renewal() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [30u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    client.submit_timestamp(
        &30,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 30, &hash, NOW),
    );

    // The creating authority renews twice, so the chain holds two entries.
    let first_at = NOW + ONE_YEAR;
    c.env.ledger().with_mut(|l| l.timestamp = first_at);
    let sig1 = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 30, &hash, first_at);
    client.renew_timestamp(&30, &first_at, &c.tsa_pub, &sig1);

    let second_at = NOW + 2 * ONE_YEAR;
    c.env.ledger().with_mut(|l| l.timestamp = second_at);
    let sig2 = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 30, &hash, second_at);
    client.renew_timestamp(&30, &second_at, &c.tsa_pub, &sig2);

    let history = client.get_renewal_history(&30);
    assert_eq!(history.len(), 2);
    let r0 = history.get(0).unwrap();
    assert_eq!(r0.authority, c.tsa_pub);
    assert_eq!(r0.timestamp, first_at);
    assert_eq!(r0.recorded_at, first_at);
    assert_eq!(r0.signature, sig1);
    let r1 = history.get(1).unwrap();
    assert_eq!(r1.authority, c.tsa_pub);
    assert_eq!(r1.timestamp, second_at);
    assert_eq!(r1.signature, sig2);

    // The record still shows only the latest renewal.
    let rec = client.get_timestamped_record(&30);
    assert_eq!(rec.renewal_count, 2);
    assert_eq!(rec.renewal_signature, Some(sig2));
    assert_eq!(rec.last_timestamp, second_at);

    // Every renewal verifies against the authority that signed it.
    assert!(client.verify_timestamp_signature(&30));

    // A record that was never renewed has an empty history. An unknown record errors.
    client.submit_timestamp(
        &31,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 31, &hash, NOW),
    );
    assert_eq!(client.get_renewal_history(&31).len(), 0);
    assert_eq!(
        client.try_get_renewal_history(&999),
        Err(Ok(ContractError::RecordNotFound))
    );
}

/// Issue #2106: the renewal list is bounded, and the cap is an explicit rejection.
#[test]
fn renewals_are_bounded_per_record() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [31u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    client.submit_timestamp(
        &32,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 32, &hash, NOW),
    );

    for i in 1..=MAX_RENEWALS_PER_RECORD as u64 {
        let ts = NOW + i;
        c.env.ledger().with_mut(|l| l.timestamp = ts);
        let sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 32, &hash, ts);
        client.renew_timestamp(&32, &ts, &c.tsa_pub, &sig);
    }
    assert_eq!(
        client.get_renewal_history(&32).len(),
        MAX_RENEWALS_PER_RECORD
    );

    let ts = NOW + MAX_RENEWALS_PER_RECORD as u64 + 1;
    c.env.ledger().with_mut(|l| l.timestamp = ts);
    let sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 32, &hash, ts);
    assert_eq!(
        client.try_renew_timestamp(&32, &ts, &c.tsa_pub, &sig),
        Err(Ok(ContractError::RenewalLimitReached))
    );
    assert_eq!(
        client.get_renewal_history(&32).len(),
        MAX_RENEWALS_PER_RECORD
    );
}

/// Issue #2107: an authority cannot be extended beyond the maximum term from now.
#[test]
fn authority_term_is_capped_on_renewal() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    assert_eq!(
        client.get_max_authority_term(),
        DEFAULT_MAX_AUTHORITY_TERM_SECS
    );

    // Exactly at the cap is accepted.
    client.renew_authority(
        &c.admin,
        &c.tsa_pub,
        &(NOW + DEFAULT_MAX_AUTHORITY_TERM_SECS),
    );
    // One second past the cap is rejected, and the stored value is unchanged.
    assert_eq!(
        client.try_renew_authority(
            &c.admin,
            &c.tsa_pub,
            &(NOW + DEFAULT_MAX_AUTHORITY_TERM_SECS + 1)
        ),
        Err(Ok(ContractError::AuthorityTermTooLong))
    );
    assert_eq!(
        client.get_authority(&c.tsa_pub).valid_until,
        NOW + DEFAULT_MAX_AUTHORITY_TERM_SECS
    );

    // The cap is measured from the ledger time of the renewal.
    let later = NOW + ONE_YEAR;
    c.env.ledger().with_mut(|l| l.timestamp = later);
    client.renew_authority(
        &c.admin,
        &c.tsa_pub,
        &(later + DEFAULT_MAX_AUTHORITY_TERM_SECS),
    );
    assert_eq!(
        client.try_renew_authority(
            &c.admin,
            &c.tsa_pub,
            &(later + DEFAULT_MAX_AUTHORITY_TERM_SECS + 1)
        ),
        Err(Ok(ContractError::AuthorityTermTooLong))
    );
}

/// Issue #2107: the cap is configurable by the admin, within fixed bounds.
#[test]
fn authority_term_cap_is_configurable_within_bounds() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);

    assert_eq!(
        client.try_set_max_authority_term(&c.admin, &(MIN_AUTHORITY_TERM_SECS - 1)),
        Err(Ok(ContractError::InvalidAuthorityTerm))
    );
    assert_eq!(
        client.try_set_max_authority_term(&c.admin, &(MAX_AUTHORITY_TERM_SECS + 1)),
        Err(Ok(ContractError::InvalidAuthorityTerm))
    );
    client.set_max_authority_term(&c.admin, &ONE_YEAR);
    assert_eq!(client.get_max_authority_term(), ONE_YEAR);

    assert_eq!(
        client.try_renew_authority(&c.admin, &c.tsa_pub, &(NOW + ONE_YEAR + 1)),
        Err(Ok(ContractError::AuthorityTermTooLong))
    );
    client.renew_authority(&c.admin, &c.tsa_pub, &(NOW + ONE_YEAR));

    let stranger = Address::generate(&c.env);
    assert_eq!(
        client.try_set_max_authority_term(&stranger, &ONE_YEAR),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );
}

/// Issue #1983: `record_id` is caller-chosen, so a front-runner that registers
/// its own authority could reserve a predictable identifier before the rightful
/// submitter. The rightful submitter must still be able to record its own
/// record under that identifier.
#[test]
fn front_run_squatting_does_not_block_rightful_submitter() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);

    // A second, admin-registered authority plays the front-runner.
    let attacker = SigningKey::from_bytes(&[9u8; 32]);
    let attacker_pub = BytesN::from_array(&c.env, &attacker.verifying_key().to_bytes());
    client.add_authority(&c.admin, &attacker_pub, &(NOW + TEN_YEARS));

    // The front-runner reserves the identifier first, with its own hash.
    let squat_hash = [5u8; 32];
    let squat_sig = sign(&attacker, &c.env, TSA_DOMAIN, 77, &squat_hash, NOW - 60);
    client.submit_timestamp(
        &77,
        &BytesN::from_array(&c.env, &squat_hash),
        &(NOW - 60),
        &attacker_pub,
        &squat_sig,
    );

    // The rightful submitter attests the same identifier for its record.
    let real_hash = [4u8; 32];
    let real_sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 77, &real_hash, NOW - 30);
    let res = client.try_submit_timestamp(
        &77,
        &BytesN::from_array(&c.env, &real_hash),
        &(NOW - 30),
        &c.tsa_pub,
        &real_sig,
    );
    assert!(
        matches!(res, Ok(Ok(()))),
        "a squatted record_id blocked the rightful submitter"
    );
}

/// Issues #1984 and #2100: an invalid Ed25519 signature must surface as a typed
/// contract error, not as a host trap. A trap reaches callers as an abort with no
/// ContractError, so `try_` returns `Err(Err(_))` rather than `Err(Ok(_))`.
#[test]
fn invalid_signature_returns_contract_error_not_host_panic() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [6u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    let other = SigningKey::from_bytes(&[8u8; 32]);
    let bad = sign(&other, &c.env, TSA_DOMAIN, 9, &hash, NOW);
    assert_eq!(
        client.try_submit_timestamp(&9, &hash_b, &NOW, &c.tsa_pub, &bad),
        Err(Ok(ContractError::InvalidSignature))
    );

    // The rejected attestation must not leave a record behind.
    assert!(client.try_get_timestamped_record(&9).is_err());
}

/// Issue #2109: a record and its authority must outlive the default 30-day
/// persistent TTL. Records are valid for years, so a short TTL would archive them
/// while they are still meant to be verifiable.
#[test]
fn records_and_authorities_outlive_the_default_ttl() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [9u8; 32];
    let ts = NOW - 60;
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 42, &hash, ts);
    client.submit_timestamp(
        &42,
        &BytesN::from_array(&c.env, &hash),
        &ts,
        &c.tsa_pub,
        &sig,
    );

    let (record_ttl, authority_ttl) = c.env.as_contract(&c.id, || {
        (
            c.env.storage().persistent().get_ttl(&DataKey::Record(42)),
            c.env
                .storage()
                .persistent()
                .get_ttl(&DataKey::Authority(c.tsa_pub.clone())),
        )
    });
    assert!(
        record_ttl > TTL_TARGET,
        "record TTL {record_ttl} is within the default window"
    );
    assert!(
        authority_ttl > TTL_TARGET,
        "authority TTL {authority_ttl} is within the default window"
    );

    // Move the ledger well past the default window. Both entries must still be readable.
    c.env.ledger().with_mut(|l| l.sequence_number += 1_000_000);
    assert_eq!(client.get_timestamped_record(&42).created_at, ts);
    assert_eq!(
        client.get_authority(&c.tsa_pub).valid_until,
        NOW + TEN_YEARS
    );
    client.refresh_record_ttl(&42);
    client.refresh_authority_ttl(&c.tsa_pub);
}

/// Issue #2109: pruning is refused during validity and the grace period. Once it
/// is allowed, the record is removed and its id cannot be attested again.
#[test]
fn pruning_waits_for_grace_and_retires_the_record_id() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    client.set_record_validity(&c.admin, &ONE_YEAR);
    let hash = [3u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let ts = NOW - 60;
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 42, &hash, ts);
    client.submit_timestamp(&42, &hash_b, &ts, &c.tsa_pub, &sig);
    let prunable_at = ts + ONE_YEAR + DEFAULT_PRUNE_GRACE_SECS;

    // Still valid, then expired but inside the grace period: both refuse to prune.
    for at in [ts + ONE_YEAR - 1, prunable_at - 1] {
        c.env.ledger().with_mut(|l| l.timestamp = at);
        assert_eq!(
            client.try_prune_record(&42),
            Err(Ok(ContractError::RecordNotPrunable))
        );
    }

    c.env.ledger().with_mut(|l| l.timestamp = prunable_at);
    client.prune_record(&42);
    assert_eq!(
        client.try_get_timestamped_record(&42),
        Err(Ok(ContractError::RecordNotFound))
    );
    assert_eq!(
        client.try_submit_timestamp(&42, &hash_b, &ts, &c.tsa_pub, &sig),
        Err(Ok(ContractError::RecordExists)),
        "a pruned record id was attested again"
    );
}

/// Issue #2109: the grace period is admin-only and bounded.
#[test]
fn prune_grace_is_admin_only_and_bounded() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    assert_eq!(client.get_prune_grace(), DEFAULT_PRUNE_GRACE_SECS);

    assert_eq!(
        client.try_set_prune_grace(&c.admin, &(MIN_PRUNE_GRACE_SECS - 1)),
        Err(Ok(ContractError::InvalidGrace))
    );
    assert_eq!(
        client.try_set_prune_grace(&c.admin, &(MAX_PRUNE_GRACE_SECS + 1)),
        Err(Ok(ContractError::InvalidGrace))
    );

    let other = Address::generate(&c.env);
    assert_eq!(
        client.try_set_prune_grace(&other, &MIN_PRUNE_GRACE_SECS),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );

    client.set_prune_grace(&c.admin, &(2 * MIN_PRUNE_GRACE_SECS));
    assert_eq!(client.get_prune_grace(), 2 * MIN_PRUNE_GRACE_SECS);
}

/// Issue #2100: a creation signature with one flipped bit is rejected with
/// `InvalidSignature`, and no record is stored.
#[test]
fn tampered_creation_signature_is_rejected() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [12u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    let mut sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 20, &hash, NOW).to_array();
    sig[0] ^= 0x01;
    let tampered = BytesN::from_array(&c.env, &sig);
    assert_eq!(
        client.try_submit_timestamp(&20, &hash_b, &NOW, &c.tsa_pub, &tampered),
        Err(Ok(ContractError::InvalidSignature))
    );
    assert!(client.try_get_timestamped_record(&20).is_err());
}

/// Issue #2100: a renewal signature with one flipped bit is rejected with
/// `InvalidSignature`, and the stored record keeps its previous timestamp.
#[test]
fn tampered_renewal_signature_is_rejected() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [13u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    client.submit_timestamp(
        &21,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 21, &hash, NOW),
    );

    let later = NOW + ONE_YEAR;
    c.env.ledger().with_mut(|l| l.timestamp = later);
    let mut sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 21, &hash, later).to_array();
    sig[63] ^= 0x80;
    let tampered = BytesN::from_array(&c.env, &sig);
    assert_eq!(
        client.try_renew_timestamp(&21, &later, &c.tsa_pub, &tampered),
        Err(Ok(ContractError::InvalidSignature))
    );
    let rec = client.get_timestamped_record(&21);
    assert_eq!(rec.last_timestamp, NOW);
    assert_eq!(rec.renewal_count, 0);
}

const ONE_DAY: u64 = 24 * 60 * 60;
const LEDGERS_PER_DAY_TEST: u32 = 17_280;

/// Moves the ledger forward by `days`, keeping the sequence and timestamp in step.
fn advance_days(env: &Env, days: u32) {
    env.ledger().with_mut(|l| {
        l.sequence_number += days * LEDGERS_PER_DAY_TEST;
        l.timestamp += u64::from(days) * ONE_DAY;
    });
}

/// Instance TTL the contract sets (30 days), in ledgers. With the ledger minimum
/// persistent TTL set to this, the authority stays live while the instance TTL is tested.
const THIRTY_DAYS_LEDGERS: u32 = 30 * LEDGERS_PER_DAY_TEST;

/// Issue #2102: a submission must keep instance storage alive. Without the
/// extension, the instance expires 30 days after `initialize`, and the stored
/// validity is lost.
#[test]
fn submission_extends_instance_ttl_so_validity_survives() {
    let c = setup_with_min_persistent_ttl(Some(THIRTY_DAYS_LEDGERS));
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [17u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);

    // Day 25: the authority is still live, and the submission extends instance TTL.
    advance_days(&c.env, 25);
    let now = c.env.ledger().timestamp();
    client.submit_timestamp(
        &50,
        &hash_b,
        &now,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 50, &hash, now),
    );

    // Day 35: past the original 30-day TTL, but still readable.
    advance_days(&c.env, 10);
    assert_eq!(client.get_record_validity(), DEFAULT_RECORD_VALIDITY_SECS);
}

/// Issue #2102: admin writes also extend instance TTL.
#[test]
fn admin_write_extends_instance_ttl() {
    let c = setup_with_min_persistent_ttl(Some(THIRTY_DAYS_LEDGERS));
    let client = TimestampingClient::new(&c.env, &c.id);

    // Day 25: an admin write extends the instance TTL.
    advance_days(&c.env, 25);
    client.set_record_validity(&c.admin, &ONE_YEAR);

    // Day 35: past the original 30-day TTL, still readable with the admin's value.
    advance_days(&c.env, 10);
    assert_eq!(client.get_record_validity(), ONE_YEAR);
}

/// Issue #2102: a missing validity is an error. Records must not silently get the
/// default five-year period in its place.
#[test]
fn missing_record_validity_is_an_error_not_the_default() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    c.env.as_contract(&c.id, || {
        c.env
            .storage()
            .instance()
            .remove(&crate::DataKey::RecordValidity);
    });

    let hash = [18u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let sig = sign(&c.tsa, &c.env, TSA_DOMAIN, 51, &hash, NOW);
    assert_eq!(
        client.try_submit_timestamp(&51, &hash_b, &NOW, &c.tsa_pub, &sig),
        Err(Ok(ContractError::RecordValidityMissing))
    );
    assert_eq!(
        client.try_get_record_validity(),
        Err(Ok(ContractError::RecordValidityMissing))
    );
    assert!(client.try_get_timestamped_record(&51).is_err());
}

/// Issue #2100: `verify_timestamp_signature` returns `false` for a stored record
/// whose creation or renewal signature no longer verifies, instead of trapping.
#[test]
fn verify_reports_false_for_tampered_stored_signatures() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [14u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    client.submit_timestamp(
        &22,
        &hash_b,
        &NOW,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 22, &hash, NOW),
    );
    assert!(client.verify_timestamp_signature(&22));

    // Corrupt the stored creation signature, as storage damage would.
    let mut rec = client.get_timestamped_record(&22);
    let mut bad_creation = rec.creation_signature.to_array();
    bad_creation[10] ^= 0x04;
    rec.creation_signature = BytesN::from_array(&c.env, &bad_creation);
    c.env.as_contract(&c.id, || {
        c.env
            .storage()
            .persistent()
            .set(&crate::DataKey::Record(22), &rec);
    });
    assert!(!client.verify_timestamp_signature(&22));

    // A record with an intact creation signature and a corrupted renewal signature.
    let mut rec = client.get_timestamped_record(&22);
    rec.creation_signature = BytesN::from_array(
        &c.env,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 22, &hash, NOW).to_array(),
    );
    let mut bad_renewal = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 22, &hash, NOW).to_array();
    bad_renewal[0] ^= 0x01;
    rec.renewal_signature = Some(BytesN::from_array(&c.env, &bad_renewal));
    c.env.as_contract(&c.id, || {
        c.env
            .storage()
            .persistent()
            .set(&crate::DataKey::Record(22), &rec);
    });
    assert!(!client.verify_timestamp_signature(&22));
}

/// #2098: a record created before a revocation must keep the validity that
/// `is_timestamp_valid` reports, and renewing it must be possible while the
/// renewal time is still before `revoked_at`.
#[test]
fn renewal_before_revocation_is_accepted_and_keeps_record_valid() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [20u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let created = NOW - 1000;
    client.submit_timestamp(
        &20,
        &hash_b,
        &created,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 20, &hash, created),
    );
    client.revoke_authority(&c.admin, &c.tsa_pub, &(NOW - 500));
    assert!(client.is_timestamp_valid(&20));

    // At the revocation time itself the renewal is rejected.
    let at_revocation = NOW - 500;
    let boundary_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 20, &hash, at_revocation);
    assert_eq!(
        client.try_renew_timestamp(&20, &at_revocation, &c.tsa_pub, &boundary_sig),
        Err(Ok(ContractError::AuthorityRevoked))
    );

    // Before the revocation time, the renewal is accepted and the record stays valid.
    let before = NOW - 600;
    let renew_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 20, &hash, before);
    client.renew_timestamp(&20, &before, &c.tsa_pub, &renew_sig);
    let rec = client.get_timestamped_record(&20);
    assert_eq!(rec.last_timestamp, before);
    assert_eq!(rec.renewal_count, 1);
    assert!(client.is_timestamp_valid(&20));
    assert!(client.verify_timestamp_signature(&20));
}

/// #2098: a record whose latest timestamp is at or after revocation is reported
/// invalid, and it cannot be renewed either.
#[test]
fn renewal_after_revocation_is_rejected_for_records_issued_after_it() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [21u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let created = NOW - 400;
    client.submit_timestamp(
        &21,
        &hash_b,
        &created,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 21, &hash, created),
    );
    client.revoke_authority(&c.admin, &c.tsa_pub, &(NOW - 500));
    assert!(!client.is_timestamp_valid(&21));

    let renewal = NOW - 300;
    let renew_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 21, &hash, renewal);
    assert_eq!(
        client.try_renew_timestamp(&21, &renewal, &c.tsa_pub, &renew_sig),
        Err(Ok(ContractError::AuthorityRevoked))
    );
    assert_eq!(client.get_timestamped_record(&21).renewal_count, 0);
}

/// #2099: a renewal signed by a trusted authority other than the record's creator
/// must be rejected. Accepting it would store a renewal that
/// `verify_timestamp_signature` later fails to verify.
#[test]
fn renewal_from_another_trusted_authority_is_rejected() {
    let c = setup();
    let client = TimestampingClient::new(&c.env, &c.id);
    let hash = [22u8; 32];
    let hash_b = BytesN::from_array(&c.env, &hash);
    let created = NOW - 100;
    client.submit_timestamp(
        &30,
        &hash_b,
        &created,
        &c.tsa_pub,
        &sign(&c.tsa, &c.env, TSA_DOMAIN, 30, &hash, created),
    );

    // A second authority that the admin also trusts.
    let other = SigningKey::from_bytes(&[12u8; 32]);
    let other_pub = BytesN::from_array(&c.env, &other.verifying_key().to_bytes());
    client.add_authority(&c.admin, &other_pub, &(NOW + TEN_YEARS));

    let renew_sig = sign(&other, &c.env, RENEWAL_DOMAIN, 30, &hash, NOW);
    assert_eq!(
        client.try_renew_timestamp(&30, &NOW, &other_pub, &renew_sig),
        Err(Ok(ContractError::AuthorityMismatch))
    );

    // The rejected renewal leaves the record untouched, and it still verifies.
    let rec = client.get_timestamped_record(&30);
    assert_eq!(rec.last_timestamp, created);
    assert_eq!(rec.renewal_count, 0);
    assert_eq!(rec.renewal_signature, None);
    assert!(client.verify_timestamp_signature(&30));

    // The record's own authority can still renew it.
    let own_sig = sign(&c.tsa, &c.env, RENEWAL_DOMAIN, 30, &hash, NOW);
    client.renew_timestamp(&30, &NOW, &c.tsa_pub, &own_sig);
    assert!(client.verify_timestamp_signature(&30));
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct LegacyAuthority {
    pub key: BytesN<32>,
    pub added_at: u64,
    pub valid_until: u64,
    pub revoked_at: Option<u64>,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
struct LegacyTimestampedRecord {
    pub record_id: u64,
    pub record_hash: BytesN<32>,
    pub created_at: u64,
    pub authority: BytesN<32>,
    pub creation_signature: BytesN<64>,
    pub last_timestamp: u64,
    pub renewal_count: u32,
    pub renewal_signature: Option<BytesN<64>>,
    pub expires_at: u64,
}

#[test]
fn timestamping_storage_layout_compatibility() {
    let env = Env::default();

    let legacy_authority = LegacyAuthority {
        key: BytesN::from_array(&env, &[0x11; 32]),
        added_at: 0x0102030405060708,
        valid_until: 0x1112131415161718,
        revoked_at: Some(0x2122232425262728),
    };
    let authority = Authority::from_xdr(&env, &legacy_authority.to_xdr(&env))
        .expect("legacy Authority layout must remain decodable");
    assert_eq!(authority.key, legacy_authority.key);
    assert_eq!(authority.added_at, legacy_authority.added_at);
    assert_eq!(authority.valid_until, legacy_authority.valid_until);
    assert_eq!(authority.revoked_at, legacy_authority.revoked_at);

    let legacy_record = LegacyTimestampedRecord {
        record_id: 0x0102030405060708,
        record_hash: BytesN::from_array(&env, &[0x22; 32]),
        created_at: 0x1112131415161718,
        authority: BytesN::from_array(&env, &[0x33; 32]),
        creation_signature: BytesN::from_array(&env, &[0x44; 64]),
        last_timestamp: 0x2122232425262728,
        renewal_count: 0x31323334,
        renewal_signature: Some(BytesN::from_array(&env, &[0x55; 64])),
        expires_at: 0x4142434445464748,
    };
    let record =
        TimestampedRecord::from_xdr(&env, &legacy_record.to_xdr(&env))
            .expect("legacy TimestampedRecord layout must remain decodable");
    assert_eq!(record.record_id, legacy_record.record_id);
    assert_eq!(record.record_hash, legacy_record.record_hash);
    assert_eq!(record.created_at, legacy_record.created_at);
    assert_eq!(record.authority, legacy_record.authority);
    assert_eq!(record.creation_signature, legacy_record.creation_signature);
    assert_eq!(record.last_timestamp, legacy_record.last_timestamp);
    assert_eq!(record.renewal_count, legacy_record.renewal_count);
    assert_eq!(record.renewal_signature, legacy_record.renewal_signature);
    assert_eq!(record.expires_at, legacy_record.expires_at);
}
