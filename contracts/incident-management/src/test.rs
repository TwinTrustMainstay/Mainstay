#![cfg(test)]

use crate::{
    DataKey, IncidentManagement, IncidentManagementClient, Severity, Status, DUPLICATE_WINDOW_SECS,
    MAX_OPEN_PER_REPORTER,
};
use soroban_sdk::testutils::storage::{Instance as _, Persistent as _};
use soroban_sdk::xdr::ToXdr;
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Events, Ledger as _},
    vec, Address, Env, IntoVal, String, TryFromVal,
};

fn setup(env: &Env) -> (IncidentManagementClient<'_>, Address) {
    env.mock_all_auths();
    let id = env.register(IncidentManagement, ());
    let client = IncidentManagementClient::new(env, &id);
    let admin = Address::generate(env);
    client.initialize(&admin);
    (client, admin)
}

/// Advances the ledger clock past the duplicate-title window.
fn advance_past_duplicate_window(env: &Env) {
    let now = env.ledger().timestamp();
    env.ledger().set_timestamp(now + DUPLICATE_WINDOW_SECS + 1);
}

fn open(env: &Env, client: &IncidentManagementClient, sev: Severity) -> u64 {
    // Each helper-opened incident lands outside the duplicate window of the previous one,
    // so tests that open several incidents get distinct ids.
    advance_past_duplicate_window(env);
    let reporter = Address::generate(env);
    client.open_incident(&reporter, &String::from_str(env, "Generator outage"), &sev)
}

fn open_titled(
    env: &Env,
    client: &IncidentManagementClient,
    reporter: &Address,
    title: &str,
) -> u64 {
    client.open_incident(reporter, &String::from_str(env, title), &Severity::Sev3)
}

#[test]
fn open_incident_assigns_sequential_ids() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    assert_eq!(client.get_incident_count(), 0);

    let a = open(&env, &client, Severity::Sev3);
    let b = open(&env, &client, Severity::Sev1);
    assert_eq!((a, b), (1, 2));
    assert_eq!(client.get_incident_count(), 2);

    let inc = client.get_incident(&b);
    assert_eq!(inc.status, Status::Open);
    assert_eq!(inc.severity, Severity::Sev1);
    assert_eq!(inc.resolved_at, 0);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn open_incident_rejects_empty_title() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let reporter = Address::generate(&env);
    client.open_incident(&reporter, &String::from_str(&env, ""), &Severity::Sev4);
}

#[test]
fn lifecycle_open_to_closed_for_minor_incident() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);

    client.update_status(&admin, &id, &Status::Mitigated);
    client.update_status(&admin, &id, &Status::Resolved);
    assert_eq!(
        client.get_incident(&id).resolved_at,
        env.ledger().timestamp()
    );

    client.update_status(&admin, &id, &Status::Closed);
    assert_eq!(client.get_incident(&id).status, Status::Closed);
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn invalid_transition_is_rejected() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    // Open -> Closed skips Resolved.
    client.update_status(&admin, &id, &Status::Closed);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn sev1_cannot_close_without_postmortem() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev1);
    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);
}

#[test]
fn sev2_can_close_after_postmortem() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    client.update_status(&admin, &id, &Status::Resolved);
    client.record_postmortem(&admin, &id, &String::from_str(&env, "Pump seal failed"));
    client.update_status(&admin, &id, &Status::Closed);

    let inc = client.get_incident(&id);
    assert_eq!(inc.status, Status::Closed);
    assert_eq!(inc.root_cause, String::from_str(&env, "Pump seal failed"));
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn postmortem_requires_resolved_incident() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    client.record_postmortem(&admin, &id, &String::from_str(&env, "Too early"));
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_update_status() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let intruder = Address::generate(&env);
    client.update_status(&intruder, &id, &Status::Mitigated);
}

#[test]
fn action_items_are_tracked_and_completed_by_owner() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    let owner = Address::generate(&env);

    let item = client.add_action_item(
        &admin,
        &id,
        &String::from_str(&env, "Add seal pressure alert"),
        &owner,
    );
    assert_eq!(item, 0);

    client.complete_action_item(&owner, &id, &item);
    let items = client.get_action_items(&id);
    assert_eq!(items.len(), 1);
    assert!(items.get(0).unwrap().completed);
}

#[test]
#[should_panic(expected = "Error(Contract, #9)")]
fn only_item_owner_can_complete_action_item() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    let owner = Address::generate(&env);
    let other = Address::generate(&env);
    let item = client.add_action_item(&admin, &id, &String::from_str(&env, "Review"), &owner);
    client.complete_action_item(&other, &id, &item);
}

#[test]
#[should_panic(expected = "Error(Contract, #7)")]
fn unknown_action_item_is_rejected() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    let owner = Address::generate(&env);
    client.complete_action_item(&owner, &id, &99);
}

#[test]
fn reopened_incident_keeps_postmortem_and_can_resolve_again() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    client.update_status(&admin, &id, &Status::Resolved);
    client.record_postmortem(&admin, &id, &String::from_str(&env, "Pump seal failed"));

    client.reopen_incident(
        &admin,
        &id,
        &String::from_str(&env, "Seal leaked again after restart"),
    );
    let reopened = client.get_incident(&id);
    assert_eq!(reopened.status, Status::Open);
    assert_eq!(reopened.resolved_at, 0);
    assert_eq!(reopened.reopen_count, 1);
    assert_eq!(
        reopened.root_cause,
        String::from_str(&env, "Pump seal failed")
    );

    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);
    let closed = client.get_incident(&id);
    assert_eq!(closed.status, Status::Closed);
    assert_eq!(
        closed.root_cause,
        String::from_str(&env, "Pump seal failed")
    );
    assert_eq!(closed.reopen_count, 1);
}

#[test]
#[should_panic(expected = "Error(Contract, #8)")]
fn reopen_requires_a_reason() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    client.reopen_incident(&admin, &id, &String::from_str(&env, ""));
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn reopen_rejected_for_unresolved_incident() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Mitigated);
    client.reopen_incident(&admin, &id, &String::from_str(&env, "Not resolved yet"));
}

#[test]
#[should_panic(expected = "Error(Contract, #5)")]
fn closed_incident_cannot_be_reopened() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);
    client.reopen_incident(&admin, &id, &String::from_str(&env, "Too late"));
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_reopen_incident() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    let intruder = Address::generate(&env);
    client.reopen_incident(&intruder, &id, &String::from_str(&env, "Regression"));
}

#[test]
fn add_action_item_emits_event() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let owner = Address::generate(&env);

    let item_id = client.add_action_item(
        &admin,
        &id,
        &String::from_str(&env, "Add generator alert"),
        &owner,
    );

    let events = env.events().all();
    let last = events.last().unwrap();
    assert_eq!(last.0, client.address);
    assert_eq!(last.1, vec![&env, symbol_short!("inc_actn").into_val(&env)]);
    let data = <(u64, u32, Address)>::try_from_val(&env, &last.2).unwrap();
    assert_eq!(data, (id, item_id, owner));
}

#[test]
#[should_panic(expected = "Error(Contract, #12)")]
fn reporter_cannot_exceed_open_limit() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let reporter = Address::generate(&env);
    for _ in 0..MAX_OPEN_PER_REPORTER {
        advance_past_duplicate_window(&env);
        open_titled(&env, &client, &reporter, "Busy reporter");
    }
    advance_past_duplicate_window(&env);
    open_titled(&env, &client, &reporter, "one too many");
}

#[test]
fn open_limit_is_per_reporter() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let busy = Address::generate(&env);
    for _ in 0..MAX_OPEN_PER_REPORTER {
        advance_past_duplicate_window(&env);
        open_titled(&env, &client, &busy, "Busy reporter");
    }
    advance_past_duplicate_window(&env);
    let other = Address::generate(&env);
    let id = open_titled(&env, &client, &other, "Other reporter");
    assert_eq!(id, u64::from(MAX_OPEN_PER_REPORTER) + 1);
}

#[test]
fn closing_an_incident_frees_a_reporter_slot() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let reporter = Address::generate(&env);
    let mut ids = vec![&env];
    for _ in 0..MAX_OPEN_PER_REPORTER {
        advance_past_duplicate_window(&env);
        let id = open_titled(&env, &client, &reporter, "Slot holder");
        ids.push_back(id);
    }

    let first = ids.get(0).unwrap();
    client.update_status(&admin, &first, &Status::Resolved);
    client.update_status(&admin, &first, &Status::Closed);

    advance_past_duplicate_window(&env);
    let id = open_titled(&env, &client, &reporter, "Slot reused");
    assert_eq!(client.get_incident(&id).reporter, reporter);
}

#[test]
fn duplicate_title_within_window_returns_existing_id() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let reporter = Address::generate(&env);
    let first = open_titled(&env, &client, &reporter, "Pump offline");

    let now = env.ledger().timestamp();
    env.ledger().set_timestamp(now + DUPLICATE_WINDOW_SECS);
    let again = open_titled(&env, &client, &reporter, "Pump offline");

    assert_eq!(again, first);
    assert_eq!(client.get_incident_count(), 1);
}

#[test]
fn duplicate_title_from_another_reporter_is_still_deduplicated() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let first = open_titled(&env, &client, &Address::generate(&env), "Grid fault");
    let second = open_titled(&env, &client, &Address::generate(&env), "Grid fault");
    assert_eq!(second, first);
    assert_eq!(client.get_incident_count(), 1);
}

#[test]
fn same_title_after_window_creates_a_new_incident() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let reporter = Address::generate(&env);
    let first = open_titled(&env, &client, &reporter, "Pump offline");

    advance_past_duplicate_window(&env);
    let second = open_titled(&env, &client, &reporter, "Pump offline");

    assert_ne!(second, first);
    assert_eq!(client.get_incident_count(), 2);
}

#[test]
fn duplicate_open_does_not_consume_reporter_slot() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let reporter = Address::generate(&env);
    open_titled(&env, &client, &reporter, "Repeated alarm");
    for _ in 0..(MAX_OPEN_PER_REPORTER * 2) {
        open_titled(&env, &client, &reporter, "Repeated alarm");
    }
    assert_eq!(client.get_incident_count(), 1);
}

#[test]
fn update_severity_changes_severity_and_emits_audit_event() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev4);

    client.update_severity(&admin, &id, &Severity::Sev1);

    // Read events before any other contract call: `env.events().all()` reports only the
    // most recent invocation.
    let events = env.events().all();
    let last = events.last().unwrap();
    assert_eq!(last.0, client.address);
    assert_eq!(last.1, vec![&env, symbol_short!("inc_sev").into_val(&env)]);
    let data = <(u64, Severity, Severity)>::try_from_val(&env, &last.2).unwrap();
    assert_eq!(data, (id, Severity::Sev4, Severity::Sev1));

    assert_eq!(client.get_incident(&id).severity, Severity::Sev1);
}

#[test]
#[should_panic(expected = "Error(Contract, #6)")]
fn closed_minor_incident_cannot_be_upgraded_to_major_without_postmortem() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);
    // The postmortem requirement is re-checked against the new severity.
    client.update_severity(&admin, &id, &Severity::Sev2);
}

#[test]
fn closed_minor_incident_upgraded_to_major_after_postmortem_is_not_blocked() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    client.record_postmortem(&admin, &id, &String::from_str(&env, "Pump seal failed"));
    client.update_status(&admin, &id, &Status::Closed);
    client.update_severity(&admin, &id, &Severity::Sev1);
    assert_eq!(client.get_incident(&id).severity, Severity::Sev1);
}

#[test]
#[should_panic(expected = "Error(Contract, #3)")]
fn non_admin_cannot_update_severity() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let intruder = Address::generate(&env);
    client.update_severity(&intruder, &id, &Severity::Sev1);
}

#[test]
fn first_resolved_at_is_kept_across_reopen() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    assert_eq!(client.get_incident(&id).first_resolved_at, 0);

    env.ledger().set_timestamp(5_000);
    client.update_status(&admin, &id, &Status::Mitigated);
    client.update_status(&admin, &id, &Status::Resolved);
    let resolved = client.get_incident(&id);
    assert_eq!(resolved.first_resolved_at, 5_000);
    assert_eq!(resolved.resolved_at, 5_000);

    env.ledger().set_timestamp(9_000);
    client.reopen_incident(&admin, &id, &String::from_str(&env, "Regression found"));
    let reopened = client.get_incident(&id);
    assert_eq!(reopened.first_resolved_at, 5_000);
    assert_eq!(reopened.resolved_at, 0);

    env.ledger().set_timestamp(12_000);
    client.update_status(&admin, &id, &Status::Resolved);
    let again = client.get_incident(&id);
    assert_eq!(again.first_resolved_at, 5_000);
    assert_eq!(again.resolved_at, 12_000);
    assert_eq!(again.reopen_count, 1);
}

#[test]
fn instance_storage_ttl_is_extended_on_incident_writes() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    open(&env, &client, Severity::Sev3);

    let ttl = env.as_contract(&client.address, || env.storage().instance().get_ttl());
    assert!(ttl >= shared::TTL_THRESHOLD);
}

#[test]
#[should_panic(expected = "Error(Contract, #10)")]
fn ids_are_never_reused_when_the_counter_is_lost() {
    let env = Env::default();
    let (client, _admin) = setup(&env);
    let first = open(&env, &client, Severity::Sev3);
    assert_eq!(first, 1);

    // Simulate the id counter expiring while the persistent incident record survives.
    env.as_contract(&client.address, || {
        env.storage().instance().remove(&DataKey::NextId);
    });

    // Opening again would reuse id 1 and overwrite the existing incident. It must be refused.
    open(&env, &client, Severity::Sev1);
}

#[test]
fn incident_and_action_item_entries_have_extended_ttl() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let owner = Address::generate(&env);
    client.add_action_item(&admin, &id, &String::from_str(&env, "Add alert"), &owner);

    env.as_contract(&client.address, || {
        let incident_ttl = env.storage().persistent().get_ttl(&DataKey::Incident(id));
        let items_ttl = env
            .storage()
            .persistent()
            .get_ttl(&DataKey::ActionItems(id));
        assert!(incident_ttl >= shared::TTL_THRESHOLD);
        assert!(items_ttl >= shared::TTL_THRESHOLD);
    });
}

#[test]
fn incident_records_survive_ledger_advance_past_default_ttl() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev2);
    let owner = Address::generate(&env);
    client.add_action_item(&admin, &id, &String::from_str(&env, "Add alert"), &owner);

    // Advance past the default persistent TTL, which is much shorter than the extended one.
    env.ledger()
        .with_mut(|li| li.sequence_number += shared::TTL_THRESHOLD);

    assert_eq!(client.get_incident(&id).severity, Severity::Sev2);
    assert_eq!(client.get_action_items(&id).len(), 1);
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn root_cause_cannot_be_rewritten_once_closed() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);
    client.record_postmortem(&admin, &id, &String::from_str(&env, "Pump seal failed"));
    client.update_status(&admin, &id, &Status::Closed);
    client.record_postmortem(
        &admin,
        &id,
        &String::from_str(&env, "Rewritten after sign-off"),
    );
}

#[test]
fn postmortem_event_carries_hashes_of_previous_and_new_text() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    client.update_status(&admin, &id, &Status::Resolved);

    let first = String::from_str(&env, "Pump seal failed");
    let second = String::from_str(&env, "Pump seal failed under load");
    client.record_postmortem(&admin, &id, &first);
    client.record_postmortem(&admin, &id, &second);

    let events = env.events().all();
    let last = events.last().unwrap();
    let data =
        <(u64, soroban_sdk::BytesN<32>, soroban_sdk::BytesN<32>)>::try_from_val(&env, &last.2)
            .unwrap();
    let hash = |s: &String| env.crypto().sha256(&s.clone().to_xdr(&env)).to_bytes();
    assert_eq!(data, (id, hash(&first), hash(&second)));
    assert_ne!(data.1, data.2);
}

#[test]
#[should_panic(expected = "Error(Contract, #11)")]
fn action_item_cannot_be_completed_once_incident_closed() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let owner = Address::generate(&env);
    let item = client.add_action_item(&admin, &id, &String::from_str(&env, "Review"), &owner);
    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);
    client.complete_action_item(&owner, &id, &item);
}

#[test]
fn action_item_state_is_unchanged_when_completion_is_refused() {
    let env = Env::default();
    let (client, admin) = setup(&env);
    let id = open(&env, &client, Severity::Sev3);
    let owner = Address::generate(&env);
    let item = client.add_action_item(&admin, &id, &String::from_str(&env, "Review"), &owner);
    client.update_status(&admin, &id, &Status::Resolved);
    client.update_status(&admin, &id, &Status::Closed);

    let result = client.try_complete_action_item(&owner, &id, &item);
    assert!(result.is_err());
    assert!(!client.get_action_items(&id).get(0).unwrap().completed);
}
