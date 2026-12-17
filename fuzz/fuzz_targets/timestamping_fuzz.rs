//! Fuzz target for the timestamping entry points (issue #2108).
//!
//! Drives random sequences of `submit_timestamp`, `renew_timestamp` and time
//! advancement against the timestamping contract. The inputs include
//! attacker-controlled record ids, timestamps, signing keys, signature bytes and
//! signature domains. After each step it checks that:
//!
//! - a rejected submission or renewal leaves the stored record unchanged,
//! - every stored record passes `verify_timestamp_signature`, so no input can
//!   leave a record in a state the contract cannot check,
//! - an accepted renewal strictly advances `last_timestamp` and increments
//!   `renewal_count`,
//! - a stored record always has `created_at <= last_timestamp < expires_at`.
//!
//! # Usage
//!
//! ```bash
//! cd fuzz && cargo fuzz run timestamping_fuzz -- -max_total_time=3600
//! ```

#![no_main]

use arbitrary::Arbitrary;
use ed25519_dalek::{Signer, SigningKey};
use libfuzzer_sys::fuzz_target;

const NOW: u64 = 1_800_000_000;
const TEN_YEARS: u64 = 10 * 365 * 24 * 60 * 60;
const MAX_OPS: usize = 64;

#[derive(Arbitrary, Debug, Clone, Copy)]
enum Key {
    /// The admin-registered TSA.
    Registered,
    /// A key that was never registered as an authority.
    Rogue,
}

#[derive(Arbitrary, Debug, Clone)]
enum TimeInput {
    /// Offset from the ledger clock, so most values fall inside the accepted window.
    Offset(i32),
    /// Any value, including ones that overflow when a validity period is added.
    Raw(u64),
}

#[derive(Arbitrary, Debug, Clone)]
enum Sig {
    /// A genuine Ed25519 signature over the attestation message.
    Valid,
    /// A genuine signature with one byte flipped.
    Corrupt(u8),
    /// Arbitrary bytes, padded or truncated to 64.
    Raw(Vec<u8>),
}

#[derive(Arbitrary, Debug)]
enum Op {
    Submit {
        record_id: u8,
        hash_seed: u8,
        timestamp: TimeInput,
        key: Key,
        /// Sign with the other key than the one named as the authority.
        mismatch: bool,
        /// Sign with the renewal domain instead of the creation domain.
        wrong_domain: bool,
        sig: Sig,
    },
    Renew {
        record_id: u8,
        timestamp: TimeInput,
        key: Key,
        mismatch: bool,
        wrong_domain: bool,
        sig: Sig,
    },
    AdvanceTime {
        secs: u16,
    },
}

#[derive(Arbitrary, Debug)]
struct FuzzInput {
    ops: Vec<Op>,
}

/// Builds the attestation message exactly as the contract does:
/// `domain || record_id (8 bytes BE) || record_hash || timestamp (8 bytes BE)`.
fn message(domain: &[u8], record_id: u64, hash: &[u8; 32], ts: u64) -> Vec<u8> {
    let mut m = domain.to_vec();
    m.extend_from_slice(&record_id.to_be_bytes());
    m.extend_from_slice(hash);
    m.extend_from_slice(&ts.to_be_bytes());
    m
}

fn apply_sig(raw: [u8; 64], sig: &Sig) -> [u8; 64] {
    match sig {
        Sig::Valid => raw,
        Sig::Corrupt(i) => {
            let mut out = raw;
            out[*i as usize % 64] ^= 0x01;
            out
        }
        Sig::Raw(bytes) => {
            let mut out = [0u8; 64];
            let n = bytes.len().min(64);
            out[..n].copy_from_slice(&bytes[..n]);
            out
        }
    }
}

fn resolve_time(input: &TimeInput) -> u64 {
    match input {
        TimeInput::Offset(off) => (NOW as i64).wrapping_add(*off as i64) as u64,
        TimeInput::Raw(ts) => *ts,
    }
}

fuzz_target!(|input: FuzzInput| {
    use soroban_sdk::{
        testutils::{Address as _, Ledger},
        Address, BytesN, Env,
    };
    use timestamping::{Timestamping, TimestampingClient, RENEWAL_DOMAIN, TSA_DOMAIN};

    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = NOW);

    let contract_id = env.register(Timestamping, ());
    let client = TimestampingClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let tsa = SigningKey::from_bytes(&[7u8; 32]);
    let rogue = SigningKey::from_bytes(&[8u8; 32]);
    let tsa_pub = BytesN::from_array(&env, &tsa.verifying_key().to_bytes());
    let rogue_pub = BytesN::from_array(&env, &rogue.verifying_key().to_bytes());
    client.add_authority(&admin, &tsa_pub, &(NOW + TEN_YEARS));

    // Returns the signing key and the authority key to claim. With `mismatch`, the
    // signature comes from the other key than the one being claimed.
    let signer_for = |key: Key, mismatch: bool| -> (SigningKey, BytesN<32>) {
        let (claimed, claimed_pub, other) = match key {
            Key::Registered => (&tsa, &tsa_pub, &rogue),
            Key::Rogue => (&rogue, &rogue_pub, &tsa),
        };
        let signer = if mismatch { other } else { claimed };
        (signer.clone(), claimed_pub.clone())
    };

    let mut touched: Vec<u64> = Vec::new();

    for op in input.ops.iter().take(MAX_OPS) {
        match op {
            Op::Submit {
                record_id,
                hash_seed,
                timestamp,
                key,
                mismatch,
                wrong_domain,
                sig,
            } => {
                let id = *record_id as u64;
                let hash = [*hash_seed; 32];
                let ts = resolve_time(timestamp);
                let (signer, authority) = signer_for(*key, *mismatch);
                let domain = if *wrong_domain {
                    RENEWAL_DOMAIN
                } else {
                    TSA_DOMAIN
                };
                let raw = signer.sign(&message(domain, id, &hash, ts)).to_bytes();
                let signature = BytesN::from_array(&env, &apply_sig(raw, sig));

                let existed = matches!(client.try_get_timestamped_record(&id), Ok(Ok(_)));
                let before = if existed {
                    Some(client.get_timestamped_record(&id))
                } else {
                    None
                };
                let res = client.try_submit_timestamp(
                    &id,
                    &BytesN::from_array(&env, &hash),
                    &ts,
                    &authority,
                    &signature,
                );
                if !matches!(res, Ok(Ok(()))) {
                    // A rejected submission must not create or change a record.
                    let after = matches!(client.try_get_timestamped_record(&id), Ok(Ok(_)));
                    assert_eq!(existed, after, "rejected submit changed record existence");
                    if let Some(before) = before {
                        assert_eq!(
                            client.get_timestamped_record(&id),
                            before,
                            "rejected submit changed an existing record"
                        );
                    }
                } else {
                    assert!(!existed, "submit accepted over an existing record");
                    touched.push(id);
                }
            }
            Op::Renew {
                record_id,
                timestamp,
                key,
                mismatch,
                wrong_domain,
                sig,
            } => {
                let id = *record_id as u64;
                let ts = resolve_time(timestamp);
                let (signer, authority) = signer_for(*key, *mismatch);
                let before = match client.try_get_timestamped_record(&id) {
                    Ok(Ok(rec)) => rec,
                    _ => {
                        // Nothing to renew: the call must fail without side effects.
                        let raw = [0u8; 64];
                        let sig = BytesN::from_array(&env, &apply_sig(raw, sig));
                        let res = client.try_renew_timestamp(&id, &ts, &authority, &sig);
                        assert!(
                            !matches!(res, Ok(Ok(()))),
                            "renewal succeeded for a missing record"
                        );
                        continue;
                    }
                };
                let domain = if *wrong_domain {
                    TSA_DOMAIN
                } else {
                    RENEWAL_DOMAIN
                };
                let raw = signer
                    .sign(&message(domain, id, &before.record_hash.to_array(), ts))
                    .to_bytes();
                let signature = BytesN::from_array(&env, &apply_sig(raw, sig));
                let res = client.try_renew_timestamp(&id, &ts, &authority, &signature);
                let after = client.get_timestamped_record(&id);
                if matches!(res, Ok(Ok(()))) {
                    assert!(after.last_timestamp > before.last_timestamp);
                    assert_eq!(after.renewal_count, before.renewal_count + 1);
                    assert_eq!(after.created_at, before.created_at);
                } else {
                    assert_eq!(after, before, "rejected renewal changed the record");
                }
            }
            Op::AdvanceTime { secs } => {
                env.ledger().with_mut(|l| {
                    l.timestamp = l.timestamp.saturating_add(*secs as u64);
                });
            }
        }

        // Invariant: every stored record can be checked by verify_timestamp_signature.
        for &id in &touched {
            if let Ok(Ok(rec)) = client.try_get_timestamped_record(&id) {
                assert_eq!(rec.record_id, id);
                assert!(rec.created_at <= rec.last_timestamp);
                assert!(rec.last_timestamp < rec.expires_at);
                assert!(
                    matches!(client.try_verify_timestamp_signature(&id), Ok(Ok(true))),
                    "stored record {id} cannot be verified"
                );
            }
        }
    }
});
