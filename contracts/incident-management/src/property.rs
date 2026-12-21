//! Property tests for the incident status machine (issue #2127).
//!
//! Random sequences of contract calls are run against both the contract and a small
//! reference model. Each call's success or failure must match what the model predicts,
//! and the invariants below are checked after every step.

#![cfg(test)]

extern crate std;

use crate::{
    IncidentManagement, IncidentManagementClient, Severity, Status, DUPLICATE_WINDOW_SECS,
};
use proptest::prelude::*;
use soroban_sdk::{testutils::Address as _, testutils::Ledger as _, Address, Env, String};
use std::vec::Vec;

#[derive(Debug, Clone)]
enum Op {
    Open {
        severity: u8,
    },
    /// `id` 0 or an id past the last opened incident is a not-found case.
    Update {
        id: u64,
        status: u8,
    },
    Reopen {
        id: u64,
        empty_reason: bool,
    },
    Postmortem {
        id: u64,
        empty_cause: bool,
    },
    SetSeverity {
        id: u64,
        severity: u8,
    },
}

#[derive(Debug, Clone)]
struct Model {
    status: Status,
    severity: Severity,
    has_root_cause: bool,
    reopen_count: u32,
    ever_resolved: bool,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        1 => (0u8..4).prop_map(|severity| Op::Open { severity }),
        4 => (0u64..8, 0u8..4).prop_map(|(id, status)| Op::Update { id, status }),
        2 => (0u64..8, any::<bool>())
            .prop_map(|(id, empty_reason)| Op::Reopen { id, empty_reason }),
        2 => (0u64..8, any::<bool>())
            .prop_map(|(id, empty_cause)| Op::Postmortem { id, empty_cause }),
        2 => (0u64..8, 0u8..4).prop_map(|(id, severity)| Op::SetSeverity { id, severity }),
    ]
}

fn status_of(n: u8) -> Status {
    match n {
        0 => Status::Open,
        1 => Status::Mitigated,
        2 => Status::Resolved,
        _ => Status::Closed,
    }
}

fn severity_of(n: u8) -> Severity {
    match n {
        0 => Severity::Sev1,
        1 => Severity::Sev2,
        2 => Severity::Sev3,
        _ => Severity::Sev4,
    }
}

fn is_major(severity: Severity) -> bool {
    matches!(severity, Severity::Sev1 | Severity::Sev2)
}

/// The transition table from `update_status`, copied from the contract.
fn transition_allowed(from: Status, to: Status) -> bool {
    matches!(
        (from, to),
        (Status::Open, Status::Mitigated)
            | (Status::Open, Status::Resolved)
            | (Status::Mitigated, Status::Resolved)
            | (Status::Resolved, Status::Closed)
    )
}

fn model_at(model: &[Model], id: u64) -> Option<&Model> {
    if id == 0 {
        return None;
    }
    model.get((id - 1) as usize)
}

fn model_at_mut(model: &mut [Model], id: u64) -> Option<&mut Model> {
    if id == 0 {
        return None;
    }
    model.get_mut((id - 1) as usize)
}

fn check_invariants(client: &IncidentManagementClient, model: &[Model]) {
    assert_eq!(client.get_incident_count(), model.len() as u64);
    for (i, expected) in model.iter().enumerate() {
        let id = i as u64 + 1;
        let inc = client.get_incident(&id);
        assert_eq!(inc.status, expected.status, "status of incident {id}");
        assert_eq!(inc.severity, expected.severity, "severity of incident {id}");
        assert_eq!(
            inc.reopen_count, expected.reopen_count,
            "reopen_count of {id}"
        );
        assert_eq!(
            !inc.root_cause.is_empty(),
            expected.has_root_cause,
            "root cause of incident {id}"
        );
        // `resolved_at` is set exactly while the incident is Resolved or Closed.
        assert_eq!(
            inc.resolved_at != 0,
            matches!(inc.status, Status::Resolved | Status::Closed),
            "resolved_at of incident {id} in status {:?}",
            inc.status
        );
        assert_eq!(
            inc.first_resolved_at != 0,
            expected.ever_resolved,
            "first_resolved_at of incident {id}"
        );
    }
}

fn run_sequence(ops: &[Op]) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(IncidentManagement, ());
    let client = IncidentManagementClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let mut model: Vec<Model> = Vec::new();
    let mut clock: u64 = 1_000;

    for op in ops {
        clock += 1;
        if matches!(op, Op::Open { .. }) {
            // Move past the duplicate-title window so every open creates a new incident.
            clock += DUPLICATE_WINDOW_SECS;
        }
        env.ledger().set_timestamp(clock);

        match *op {
            Op::Open { severity } => {
                let severity = severity_of(severity);
                let reporter = Address::generate(&env);
                let id = client.open_incident(
                    &reporter,
                    &String::from_str(&env, "Generator outage"),
                    &severity,
                );
                model.push(Model {
                    status: Status::Open,
                    severity,
                    has_root_cause: false,
                    reopen_count: 0,
                    ever_resolved: false,
                });
                assert_eq!(id, model.len() as u64);
            }
            Op::Update { id, status } => {
                let to = status_of(status);
                let expected = model_at(&model, id).is_some_and(|m| {
                    transition_allowed(m.status, to)
                        && !(to == Status::Closed && is_major(m.severity) && !m.has_root_cause)
                });
                let ok = client.try_update_status(&admin, &id, &to).is_ok();
                assert_eq!(ok, expected, "update_status({id}, {to:?})");
                if ok {
                    let m = model_at_mut(&mut model, id).unwrap();
                    m.status = to;
                    if to == Status::Resolved {
                        m.ever_resolved = true;
                    }
                }
            }
            Op::Reopen { id, empty_reason } => {
                let reason = String::from_str(&env, if empty_reason { "" } else { "Regression" });
                let expected = model_at(&model, id)
                    .is_some_and(|m| !empty_reason && m.status == Status::Resolved);
                let ok = client.try_reopen_incident(&admin, &id, &reason).is_ok();
                assert_eq!(ok, expected, "reopen_incident({id}, empty={empty_reason})");
                if model_at(&model, id).is_some_and(|m| m.status == Status::Closed) {
                    assert!(!ok, "a Closed incident {id} was reopened");
                }
                if ok {
                    let m = model_at_mut(&mut model, id).unwrap();
                    m.status = Status::Open;
                    m.reopen_count += 1;
                }
            }
            Op::Postmortem { id, empty_cause } => {
                let cause = String::from_str(&env, if empty_cause { "" } else { "Pump seal" });
                // A Closed incident's records are immutable, so only Resolved accepts a postmortem.
                let expected = model_at(&model, id)
                    .is_some_and(|m| !empty_cause && m.status == Status::Resolved);
                let ok = client.try_record_postmortem(&admin, &id, &cause).is_ok();
                assert_eq!(ok, expected, "record_postmortem({id}, empty={empty_cause})");
                if ok {
                    model_at_mut(&mut model, id).unwrap().has_root_cause = true;
                }
            }
            Op::SetSeverity { id, severity } => {
                let to = severity_of(severity);
                let expected = model_at(&model, id).is_some_and(|m| {
                    !(m.status == Status::Closed && is_major(to) && !m.has_root_cause)
                });
                let ok = client.try_update_severity(&admin, &id, &to).is_ok();
                assert_eq!(ok, expected, "update_severity({id}, {to:?})");
                if ok {
                    model_at_mut(&mut model, id).unwrap().severity = to;
                }
            }
        }

        check_invariants(&client, &model);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Any sequence of open, update, reopen, postmortem and severity calls keeps the
    /// contract in step with the model: no Closed incident is reopened, and `resolved_at`
    /// is set whenever the status is `Resolved` or `Closed`.
    #[test]
    fn status_machine_stays_consistent(ops in prop::collection::vec(op_strategy(), 1..60)) {
        run_sequence(&ops);
    }
}
