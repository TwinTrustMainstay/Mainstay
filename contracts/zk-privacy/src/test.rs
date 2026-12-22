use crate::prover::{
    blinding_for_statement, blinding_from_seed, commit_value, prove_adequacy, prove_membership,
    prove_opening, ProverError,
};
use crate::{
    BitProof, ContractError, MembershipProof, RangeProof, ZkPrivacy, ZkPrivacyClient,
    ATTESTATION_TTL_SECS, BITS_PER_TX, MAX_ROSTER, SESSION_TTL_SECS,
};
use soroban_sdk::testutils::{Address as _, Events as _, Ledger};
use soroban_sdk::{symbol_short, Address, BytesN, Env, IntoVal, TryFromVal, Vec};

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    // Provers run host crypto too, so lift the test budget. Cost tests reset it per call.
    env.cost_estimate().budget().reset_unlimited();
    let id = env.register(ZkPrivacy, ());
    let admin = Address::generate(&env);
    ZkPrivacyClient::new(&env, &id).initialize(&admin);
    (env, id, admin)
}

fn seed(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

/// Runs the multi-transaction collateral flow: begin, one call per bit chunk, finalize.
fn submit_collateral(
    env: &Env,
    client: &ZkPrivacyClient,
    owner: &Address,
    asset_id: u64,
    commitment: &BytesN<96>,
    threshold: u64,
    proof: &RangeProof,
) -> Result<(), ContractError> {
    client.begin_collateral_proof(
        owner,
        &asset_id,
        commitment,
        &threshold,
        &proof.bit_commitments,
    );
    let total = proof.bit_proofs.len();
    let mut start = 0;
    while start < total {
        let mut chunk: Vec<BitProof> = Vec::new(env);
        for k in start..(start + BITS_PER_TX).min(total) {
            chunk.push_back(proof.bit_proofs.get(k).unwrap());
        }
        client
            .try_submit_collateral_bits(&asset_id, &chunk)
            .map_err(|_| ContractError::InvalidProof)?
            .map_err(|_| ContractError::InvalidProof)?;
        start += BITS_PER_TX;
    }
    client
        .try_finalize_collateral_proof(&asset_id)
        .map_err(|_| ContractError::InvalidProof)?
        .map_err(|_| ContractError::InvalidProof)
}

#[test]
fn opening_proof_verifies_and_binds_to_commitment() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"open");
    let (c, proof) = prove_opening(&env, 777, &r, &seed(&env, 2));

    assert!(client.verify_opening(&c, &proof));

    // The same proof does not verify for a different value under the same blinding.
    let other = commit_value(&env, 778, &r);
    assert!(!client.verify_opening(&other, &proof));
}

#[test]
fn blinding_derivation_is_scoped_to_proof_statement() {
    let (env, _id, _admin) = setup();
    let seed = seed(&env, 33);
    let first = blinding_for_statement(&env, &seed, b"membership", 7, b"roster-a", b"record");
    let other_asset = blinding_for_statement(&env, &seed, b"membership", 8, b"roster-a", b"record");
    let other_roster = blinding_for_statement(&env, &seed, b"membership", 7, b"roster-b", b"record");
    let other_type = blinding_for_statement(&env, &seed, b"adequacy", 7, b"roster-a", b"record");
    assert_ne!(first.to_bytes(), other_asset.to_bytes());
    assert_ne!(first.to_bytes(), other_roster.to_bytes());
    assert_ne!(first.to_bytes(), other_type.to_bytes());
}

#[test]
fn opening_proof_rejects_tampered_response() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"open");
    let (c, mut proof) = prove_opening(&env, 42, &r, &seed(&env, 3));

    let mut arr = proof.z_v.to_array();
    arr[31] ^= 1;
    proof.z_v = BytesN::from_array(&env, &arr);
    assert!(!client.verify_opening(&c, &proof));
}

#[test]
fn maintenance_proof_hides_engineer_and_stores_record() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);

    // Three engineers on the roster. Each commitment hides the engineer's scalar.
    let r11 = blinding_from_seed(&env, &seed(&env, 10), b"eng-11");
    let r22 = blinding_from_seed(&env, &seed(&env, 10), b"eng-22");
    let r33 = blinding_from_seed(&env, &seed(&env, 10), b"eng-33");
    client.register_roster_commitment(&admin, &commit_value(&env, 11, &r11));
    client.register_roster_commitment(&admin, &commit_value(&env, 22, &r22));
    client.register_roster_commitment(&admin, &commit_value(&env, 33, &r33));
    let roster = client.get_roster();

    // Engineer 22 (roster index 1) submits a maintenance record.
    let rec_blind = blinding_from_seed(&env, &seed(&env, 4), b"rec-1");
    let record = commit_value(&env, 22, &rec_blind);
    let proof = prove_membership(
        &env,
        9,
        &record,
        &roster,
        1,
        &rec_blind,
        &r22,
        &seed(&env, 5),
    ).unwrap();

    assert!(client.verify_membership(&9, &record, &proof));
    let submitter = Address::generate(&env);
    client.set_maintenance_submitter(&admin, &submitter, &true);
    client.submit_maintenance_proof(&submitter, &9, &record, &proof);
    assert_eq!(client.get_maintenance_records(&9).len(), 1);

    // Resubmitting the same record does not duplicate it.
    client.submit_maintenance_proof(&submitter, &9, &record, &proof);
    assert_eq!(client.get_maintenance_records(&9).len(), 1);
}

#[test]
fn membership_proof_fails_for_unregistered_engineer_or_wrong_asset() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);

    let r11 = blinding_from_seed(&env, &seed(&env, 10), b"eng-11");
    let r22 = blinding_from_seed(&env, &seed(&env, 10), b"eng-22");
    client.register_roster_commitment(&admin, &commit_value(&env, 11, &r11));
    client.register_roster_commitment(&admin, &commit_value(&env, 22, &r22));
    let roster = client.get_roster();

    // Engineer 99 is not on the roster. Claiming "index 0" with a made-up
    // blinding must fail.
    let rec_blind = blinding_from_seed(&env, &seed(&env, 4), b"rec-x");
    let stranger = commit_value(&env, 99, &rec_blind);
    let bogus = prove_membership(
        &env,
        9,
        &stranger,
        &roster,
        0,
        &rec_blind,
        &r11,
        &seed(&env, 6),
    ).unwrap();
    assert!(!client.verify_membership(&9, &stranger, &bogus));
    let submitter = Address::generate(&env);
    client.set_maintenance_submitter(&admin, &submitter, &true);
    assert_eq!(
        client.try_submit_maintenance_proof(&submitter, &9, &stranger, &bogus),
        Err(Ok(ContractError::InvalidProof))
    );

    // A valid proof is bound to its asset id.
    let rec_blind2 = blinding_from_seed(&env, &seed(&env, 7), b"rec-2");
    let record = commit_value(&env, 22, &rec_blind2);
    let proof = prove_membership(
        &env,
        9,
        &record,
        &roster,
        1,
        &rec_blind2,
        &r22,
        &seed(&env, 8),
    ).unwrap();
    assert!(client.verify_membership(&9, &record, &proof));
    assert!(!client.verify_membership(&10, &record, &proof));
}

#[test]
fn roster_rejects_duplicate_commitments() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let commitment = commit_value(&env, 11, &blinding_from_seed(&env, &seed(&env, 10), b"duplicate"));

    client.register_roster_commitment(&admin, &commitment);
    assert_eq!(
        client.try_register_roster_commitment(&admin, &commitment),
        Err(Ok(ContractError::InvalidProof))
    );
    assert_eq!(client.get_roster().len(), 1);
}

#[test]
fn collateral_attestation_preserves_verified_metadata() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    env.ledger().with_mut(|li| li.timestamp = 1234);
    let blinding = blinding_from_seed(&env, &seed(&env, 1), b"version-metadata");
    let (commitment, proof) = prove_adequacy(&env, 77, 1500, &blinding, 1000, &seed(&env, 2)).unwrap();

    submit_collateral(&env, &client, &owner, 77, &commitment, 1000, &proof).unwrap();
    let attestation = client.get_collateral_attestation(&77).unwrap();
    assert_eq!(attestation.owner, owner);
    assert_eq!(attestation.commitment, commitment);
    assert_eq!(attestation.threshold, 1000);
    assert_eq!(attestation.verified_at, 1234);
    assert_eq!(attestation.expires_at, 1234 + ATTESTATION_TTL_SECS);
}

#[test]
fn maintenance_submission_requires_a_roster() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let submitter = Address::generate(&env);
    client.set_maintenance_submitter(&admin, &submitter, &true);
    let record = commit_value(&env, 1, &blinding_from_seed(&env, &seed(&env, 1), b"x"));
    let proof = MembershipProof {
        branches: Vec::new(&env),
    };
    assert_eq!(
        client.try_submit_maintenance_proof(&submitter, &1, &record, &proof),
        Err(Ok(ContractError::EmptyRoster))
    );
}

#[test]
fn maintenance_records_can_reach_the_storage_limit() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let engineer = blinding_from_seed(&env, &seed(&env, 10), b"eng-limit");
    client.register_roster_commitment(&admin, &commit_value(&env, 11, &engineer));
    let roster = client.get_roster();
    let submitter = Address::generate(&env);
    client.set_maintenance_submitter(&admin, &submitter, &true);

    for i in 0..MAX_MAINTENANCE_RECORDS {
        let mut domain = b"maintenance-limit-".to_vec();
        domain.push(i as u8);
        let rec_blind = blinding_from_seed(&env, &seed(&env, 4), &domain);
        let record = commit_value(&env, 11, &rec_blind);
        let proof = prove_membership(
            &env, 9, &record, &roster, 0, &rec_blind, &engineer, &seed(&env, 5),
        );
        client.submit_maintenance_proof(&submitter, &9, &record, &proof);
    }

    assert_eq!(client.get_maintenance_records(&9).len(), MAX_MAINTENANCE_RECORDS);
}

#[test]
fn maintenance_submission_rejects_unauthorised_caller() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let engineer = blinding_from_seed(&env, &seed(&env, 10), b"eng-11");
    client.register_roster_commitment(&admin, &commit_value(&env, 11, &engineer));
    let roster = client.get_roster();

    let rec_blind = blinding_from_seed(&env, &seed(&env, 4), b"rec-1");
    let record = commit_value(&env, 11, &rec_blind);
    let proof = prove_membership(
        &env,
        9,
        &record,
        &roster,
        0,
        &rec_blind,
        &engineer,
        &seed(&env, 5),
    ).unwrap();
    let stranger = Address::generate(&env);

    // A valid proof from an account that is not authorised is rejected.
    assert_eq!(
        client.try_submit_maintenance_proof(&stranger, &9, &record, &proof),
        Err(Ok(ContractError::UnauthorizedSubmitter))
    );
    assert_eq!(client.get_maintenance_records(&9).len(), 0);

    // Granting then revoking access toggles the outcome.
    client.set_maintenance_submitter(&admin, &stranger, &true);
    assert!(client.is_maintenance_submitter(&stranger));
    client.submit_maintenance_proof(&stranger, &9, &record, &proof);
    assert_eq!(client.get_maintenance_records(&9).len(), 1);

    client.set_maintenance_submitter(&admin, &stranger, &false);
    assert!(!client.is_maintenance_submitter(&stranger));
    assert_eq!(
        client.try_submit_maintenance_proof(&stranger, &9, &record, &proof),
        Err(Ok(ContractError::UnauthorizedSubmitter))
    );
}

#[test]
fn collateral_proof_verifies_in_chunks_and_records_owner() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();

    submit_collateral(&env, &client, &owner, 7, &c, 1000, &proof).unwrap();

    let att = client.get_collateral_attestation(&7).unwrap();
    assert_eq!(att.owner, owner);
    assert_eq!(att.threshold, 1000);
    assert!(client.get_collateral_session(&7).is_none());
    assert!(client.is_collateral_adequate(&7, &owner, &1000));
    assert!(client.is_collateral_adequate(&7, &owner, &900));
    assert!(!client.is_collateral_adequate(&7, &owner, &1001));
    assert!(!client.is_collateral_adequate(&8, &owner, &1000));
}

#[test]
fn collateral_attestation_rejects_non_owner() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let other = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    submit_collateral(&env, &client, &other, 7, &c, 1000, &proof).unwrap();

    // The attestation is valid and adequate, but was made by `other`, not the registry owner.
    assert!(client.is_collateral_adequate(&7, &other, &1000));
    assert!(!client.is_collateral_adequate(&7, &owner, &1000));
}

#[test]
fn collateral_proof_is_bound_to_threshold_and_asset() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();

    // Claiming a higher threshold than the prover used must fail.
    assert_eq!(
        submit_collateral(&env, &client, &owner, 7, &c, 1200, &proof),
        Err(ContractError::InvalidProof)
    );
    // Replaying the same proof under a different asset id must fail.
    assert_eq!(
        submit_collateral(&env, &client, &owner, 8, &c, 1000, &proof),
        Err(ContractError::InvalidProof)
    );
}

#[test]
fn collateral_prover_refuses_values_below_threshold_or_out_of_range() {
    let env = Env::default();
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    assert!(prove_adequacy(&env, 1, 999, &r, 1000, &seed(&env, 2)).is_none());
    let too_big = 1000 + (1u64 << crate::primitives::RANGE_BITS);
    assert!(prove_adequacy(&env, 1, too_big, &r, 1000, &seed(&env, 2)).is_none());
}

#[test]
fn collateral_bits_reject_tampered_and_misordered_proofs() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();

    client.begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments);

    // Chunks apply at the next unverified position, so bit 1 offered first is
    // checked as bit 0 and fails.
    let mut chunk = Vec::new(&env);
    chunk.push_back(proof.bit_proofs.get(1).unwrap());
    assert_eq!(
        client.try_submit_collateral_bits(&7, &chunk),
        Err(Ok(ContractError::InvalidProof))
    );

    // An empty chunk is out of bounds.
    let empty: Vec<BitProof> = Vec::new(&env);
    assert_eq!(
        client.try_submit_collateral_bits(&7, &empty),
        Err(Ok(ContractError::BitsOutOfOrder))
    );

    // A tampered first bit fails verification.
    let mut bp = proof.bit_proofs.get(0).unwrap();
    let mut arr = bp.z0.to_array();
    arr[31] ^= 1;
    bp.z0 = BytesN::from_array(&env, &arr);
    let mut first = Vec::new(&env);
    first.push_back(bp);
    assert_eq!(
        client.try_submit_collateral_bits(&7, &first),
        Err(Ok(ContractError::InvalidProof))
    );
}

#[test]
fn collateral_finalize_requires_all_bits() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();

    client.begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments);
    let mut chunk = Vec::new(&env);
    for k in 0..BITS_PER_TX {
        chunk.push_back(proof.bit_proofs.get(k).unwrap());
    }
    client.submit_collateral_bits(&7, &chunk);
    assert_eq!(
        client.try_finalize_collateral_proof(&7),
        Err(Ok(ContractError::IncompleteProof))
    );
    assert_eq!(
        client.try_finalize_collateral_proof(&99),
        Err(Ok(ContractError::SessionNotFound))
    );
}

#[test]
fn collateral_finalize_rejects_replacing_another_owners_attestation() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let lender_owner = Address::generate(&env);
    let attacker = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    submit_collateral(&env, &client, &lender_owner, 7, &c, 1000, &proof).unwrap();

    // A different owner opens a session for the same asset with a valid proof and tries to finalize.
    client.begin_collateral_proof(&attacker, &7, &c, &1000, &proof.bit_commitments);
    let total = proof.bit_proofs.len();
    let mut start = 0;
    while start < total {
        let mut chunk: Vec<BitProof> = Vec::new(&env);
        for k in start..(start + BITS_PER_TX).min(total) {
            chunk.push_back(proof.bit_proofs.get(k).unwrap());
        }
        client.submit_collateral_bits(&7, &chunk);
        start += BITS_PER_TX;
    }
    assert_eq!(
        client.try_finalize_collateral_proof(&7),
        Err(Ok(ContractError::AttestationConflict))
    );

    // The original attestation is untouched.
    let att = client.get_collateral_attestation(&7).unwrap();
    assert_eq!(att.owner, lender_owner);
    assert!(client.get_collateral_session(&7).is_some());
}

#[test]
fn collateral_owner_can_renew_own_attestation() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    submit_collateral(&env, &client, &owner, 7, &c, 1000, &proof).unwrap();

    assert_eq!(
        submit_collateral(&env, &client, &owner, 7, &c, 1000, &proof),
        Ok(())
    );
}

#[test]
fn expired_attestation_can_be_replaced_by_another_owner() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    submit_collateral(&env, &client, &first, 7, &c, 1000, &proof).unwrap();

    env.ledger()
        .with_mut(|l| l.timestamp += ATTESTATION_TTL_SECS + 1);
    submit_collateral(&env, &client, &second, 7, &c, 1000, &proof).unwrap();
    assert_eq!(client.get_collateral_attestation(&7).unwrap().owner, second);
}

#[test]
fn collateral_attestation_expires() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    submit_collateral(&env, &client, &owner, 7, &c, 1000, &proof).unwrap();

    env.ledger()
        .with_mut(|l| l.timestamp += ATTESTATION_TTL_SECS + 1);
    assert!(!client.is_collateral_adequate(&7, &owner, &1000));
}

#[test]
fn roster_is_admin_only_and_bounded() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let c = commit_value(&env, 1, &blinding_from_seed(&env, &seed(&env, 1), b"r"));

    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_register_roster_commitment(&stranger, &c),
        Err(Ok(ContractError::UnauthorizedAdmin))
    );

    for i in 0..MAX_ROSTER {
        let unique = commit_value(
            &env,
            i as u64 + 1,
            &blinding_from_seed(&env, &seed(&env, i as u8 + 2), b"bounded-roster"),
        );
        client.register_roster_commitment(&admin, &unique);
    }
    assert_eq!(
        client.try_register_roster_commitment(&admin, &c),
        Err(Ok(ContractError::RosterFull))
    );
}

#[test]
fn prover_rejects_malformed_roster_and_verifier_rejects_short_proof() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let blind = blinding_from_seed(&env, &seed(&env, 7), b"member");
    let record = commit_value(&env, 1, &blind);
    let empty = Vec::new(&env);
    assert_eq!(
        prove_membership(&env, 1, &record, &empty, 0, &blind, &blind, &seed(&env, 8)),
        Err(ProverError::EmptyRoster)
    );
    let roster = Vec::from_array(&env, [commit_value(&env, 1, &blind)]);
    assert_eq!(
        prove_membership(&env, 1, &record, &roster, 1, &blind, &blind, &seed(&env, 8)),
        Err(ProverError::RosterIndexOutOfRange)
    );
    let proof = prove_membership(&env, 1, &record, &roster, 0, &blind, &blind, &seed(&env, 8)).unwrap();
    let mut short = proof.clone();
    short.branches.pop_back();
    assert!(!client.verify_membership(&1, &record, &short));
    let _ = (id, admin);
}

#[test]
fn duplicate_roster_commitment_is_rejected_without_changing_roster() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let commitment = commit_value(&env, 42, &blinding_from_seed(&env, &seed(&env, 42), b"roster"));
    assert_eq!(client.register_roster_commitment(&admin, &commitment), 0);
    assert_eq!(
        client.try_register_roster_commitment(&admin, &commitment),
        Err(Ok(ContractError::DuplicateRosterCommitment))
    );
    let roster = client.get_roster();
    assert_eq!(roster.len(), 1);
    assert_eq!(roster.get(0), Some(commitment));
}

#[test]
fn membership_verification_cpu_cost_fits_transaction_budget() {
    let (env, id, admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let mut roster_blinds = Vec::new(&env);
    for i in 0..MAX_ROSTER {
        let r = blinding_from_seed(&env, &seed(&env, 10), &[b'e', i as u8]);
        roster_blinds.push_back(r.clone());
        client.register_roster_commitment(&admin, &commit_value(&env, 100 + i as u64, &r));
    }
    let roster = client.get_roster();
    let last = MAX_ROSTER - 1;
    let rec_blind = blinding_from_seed(&env, &seed(&env, 4), b"rec");
    let record = commit_value(&env, 100 + last as u64, &rec_blind);
    let proof = prove_membership(
        &env,
        1,
        &record,
        &roster,
        last,
        &rec_blind,
        &roster_blinds.get(last).unwrap(),
        &seed(&env, 5),
    ).unwrap();

    env.cost_estimate().budget().reset_unlimited();
    assert!(client.verify_membership(&1, &record, &proof));
    let cpu = env.cost_estimate().budget().cpu_instruction_cost();
    println!("MAX_ROSTER={MAX_ROSTER} membership verification CPU instructions: {cpu}");
    assert!(
        cpu < 100_000_000,
        "membership verify uses {cpu} CPU instructions"
    );
}

#[test]
fn collateral_chunk_cpu_cost_fits_transaction_budget() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    client.begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments);

    let mut chunk = Vec::new(&env);
    for k in 0..BITS_PER_TX {
        chunk.push_back(proof.bit_proofs.get(k).unwrap());
    }
    env.cost_estimate().budget().reset_unlimited();
    client.submit_collateral_bits(&7, &chunk);
    let cpu = env.cost_estimate().budget().cpu_instruction_cost();
    assert!(
        cpu < 100_000_000,
        "collateral chunk uses {cpu} CPU instructions"
    );
}

#[test]
fn open_collateral_session_cannot_be_overwritten_by_another_party() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let attacker = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    client.begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments);

    // A third party cannot discard the owner's open session.
    assert_eq!(
        client.try_begin_collateral_proof(&attacker, &7, &c, &1000, &proof.bit_commitments),
        Err(Ok(ContractError::SessionInProgress))
    );
    assert_eq!(client.get_collateral_session(&7).unwrap().owner, owner);

    // The owner also cannot restart before the session expires.
    assert_eq!(
        client.try_begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments),
        Err(Ok(ContractError::SessionInProgress))
    );

    // After expiry, the same owner may restart the session.
    env.ledger().with_mut(|l| l.timestamp += SESSION_TTL_SECS);
    client
        .try_begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments)
        .unwrap()
        .unwrap();
    assert_eq!(client.get_collateral_session(&7).unwrap().owner, owner);
}

#[test]
fn beginning_collateral_proof_emits_session_event() {
    let (env, id, _admin) = setup();
    let client = ZkPrivacyClient::new(&env, &id);
    let owner = Address::generate(&env);
    let r = blinding_from_seed(&env, &seed(&env, 1), b"collateral");
    let (c, proof) = prove_adequacy(&env, 7, 1500, &r, 1000, &seed(&env, 2)).unwrap();
    client.begin_collateral_proof(&owner, &7, &c, &1000, &proof.bit_commitments);

    let events = env.events().all();
    assert_eq!(events.len(), 1);
    let (contract, topics, data) = events.get(0).unwrap();
    assert_eq!(contract, id);
    assert_eq!(
        topics,
        soroban_sdk::vec![
            &env,
            symbol_short!("COLL_BEG").into_val(&env),
            7u64.into_val(&env)
        ]
    );
    assert_eq!(Address::try_from_val(&env, &data).unwrap(), owner);
}
