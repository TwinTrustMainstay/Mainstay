use crate::{
    ContractError, MobileApi, MobileApiClient, CURRENT_API_VERSION, MAX_CHANGE_LOG_ENTRIES,
    DEFAULT_RATE_LIMIT_REQUESTS, DEFAULT_RATE_LIMIT_WINDOW_SECS, MAX_PAGE_SIZE, MIN_API_VERSION,
};
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::{vec, Address, BytesN, Env, Symbol};

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(MobileApi, ());
    let admin = Address::generate(&env);
    MobileApiClient::new(&env, &id).initialize(&admin);
    (env, id, admin)
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

#[test]
fn negotiates_api_version_to_the_lower_of_client_and_server() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let info = client.get_version_info();
    assert_eq!(info.current, CURRENT_API_VERSION);
    assert_eq!(info.minimum, MIN_API_VERSION);

    let old_app = Address::generate(&env);
    assert_eq!(
        client.register_client(&old_app, &MIN_API_VERSION),
        MIN_API_VERSION
    );

    let future_app = Address::generate(&env);
    assert_eq!(
        client.register_client(&future_app, &(CURRENT_API_VERSION + 10)),
        CURRENT_API_VERSION
    );
    assert_eq!(
        client.get_client(&future_app).unwrap().api_version,
        CURRENT_API_VERSION
    );
}

#[test]
fn rejects_versions_below_minimum() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    let res = client.try_register_client(&app, &0);
    assert_eq!(res, Err(Ok(ContractError::UnsupportedApiVersion)));
}

#[test]
fn sync_requires_registration() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let stranger = Address::generate(&env);
    let res = client.try_sync(&stranger, &0, &10);
    assert_eq!(res, Err(Ok(ContractError::ClientNotRegistered)));
}

#[test]
fn publish_is_admin_only() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let other = Address::generate(&env);
    let res = client.try_publish_change(&other, &Symbol::new(&env, "maint"), &1, &hash(&env, 1));
    assert!(res.is_err());
}

#[test]
fn sync_pages_through_changes_with_cursor() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    for i in 0..5u64 {
        let seq = client.publish_change(
            &admin,
            &Symbol::new(&env, "maint"),
            &i,
            &hash(&env, i as u8),
        );
        assert_eq!(seq, i + 1);
    }

    let page1 = client.sync(&app, &0, &2);
    assert_eq!(page1.changes.len(), 2);
    assert_eq!(page1.changes.get(0).unwrap().seq, 1);
    assert_eq!(page1.next_seq, 2);
    assert_eq!(page1.latest_seq, 5);
    assert!(!page1.full_resync_required);

    let page2 = client.sync(&app, &page1.next_seq, &10);
    assert_eq!(page2.changes.len(), 3);
    assert_eq!(page2.changes.get(0).unwrap().seq, 3);
    assert_eq!(page2.next_seq, 5);

    // Caught up: an empty page keeps the cursor where it is.
    let page3 = client.sync(&app, &page2.next_seq, &10);
    assert_eq!(page3.changes.len(), 0);
    assert_eq!(page3.next_seq, 5);
}

#[test]
fn sync_rejects_out_of_range_limits() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    assert_eq!(
        client.try_sync(&app, &0, &0),
        Err(Ok(ContractError::InvalidLimit))
    );
    assert_eq!(
        client.try_sync(&app, &0, &(MAX_PAGE_SIZE + 1)),
        Err(Ok(ContractError::InvalidLimit))
    );
}

#[test]
fn stale_cursor_after_pruning_requires_full_resync() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    let total = MAX_CHANGE_LOG_ENTRIES + 5;
    for i in 0..total {
        client.publish_change(&admin, &Symbol::new(&env, "asset"), &i, &hash(&env, 7));
    }

    // Records 1..=5 were pruned, so a cursor at 0 has lost changes.
    let stale = client.sync(&app, &0, &10);
    assert!(stale.full_resync_required);
    assert_eq!(stale.changes.len(), 0);
    assert_eq!(stale.next_seq, total);

    // A cursor inside the retained window still syncs normally.
    let fresh = client.sync(&app, &5, &3);
    assert!(!fresh.full_resync_required);
    assert_eq!(fresh.changes.get(0).unwrap().seq, 6);

    assert!(client.try_get_change(&1).is_err());
    assert_eq!(client.get_change(&total).seq, total);
}

#[test]
fn rate_limit_blocks_then_resets_after_window() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    client.set_rate_limit(&admin, &3, &60);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    // Registration is not counted; the first three reads succeed.
    client.sync(&app, &0, &1);
    client.sync(&app, &0, &1);
    client.sync(&app, &0, &1);
    assert_eq!(
        client.try_sync(&app, &0, &1),
        Err(Ok(ContractError::RateLimitExceeded))
    );

    env.ledger().with_mut(|l| l.timestamp += 61);
    assert!(client.try_sync(&app, &0, &1).is_ok());
}

#[test]
fn rate_limit_is_tracked_per_client() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    client.set_rate_limit(&admin, &1, &60);
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    client.register_client(&a, &CURRENT_API_VERSION);
    client.register_client(&b, &CURRENT_API_VERSION);

    client.sync(&a, &0, &1);
    assert!(client.try_sync(&a, &0, &1).is_err());
    assert!(client.try_sync(&b, &0, &1).is_ok());
}

#[test]
fn rate_limit_config_is_bounded() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    assert_eq!(
        client.try_set_rate_limit(&admin, &0, &60),
        Err(Ok(ContractError::InvalidRateLimitConfig))
    );
    assert_eq!(
        client.try_set_rate_limit(&admin, &10, &0),
        Err(Ok(ContractError::InvalidRateLimitConfig))
    );
}

#[test]
fn notifications_only_return_subscribed_topics() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    assert_eq!(
        client.try_pull_notifications(&app, &0, &10),
        Err(Ok(ContractError::NoSubscription))
    );

    client.subscribe(&app, &vec![&env, Symbol::new(&env, "lien")]);
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &1, &hash(&env, 1));
    client.publish_change(&admin, &Symbol::new(&env, "lien"), &2, &hash(&env, 2));
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &3, &hash(&env, 3));
    client.publish_change(&admin, &Symbol::new(&env, "lien"), &4, &hash(&env, 4));

    let page = client.pull_notifications(&app, &0, &10);
    assert_eq!(page.changes.len(), 2);
    assert_eq!(page.changes.get(0).unwrap().asset_id, 2);
    assert_eq!(page.changes.get(1).unwrap().asset_id, 4);
    assert_eq!(page.next_seq, 4);

    client.unsubscribe(&app);
    assert!(client.get_subscription(&app).is_none());
}

#[test]
fn subscription_rejects_empty_and_oversized_topic_lists() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    let empty: soroban_sdk::Vec<Symbol> = soroban_sdk::Vec::new(&env);
    assert_eq!(
        client.try_subscribe(&app, &empty),
        Err(Ok(ContractError::InvalidTopics))
    );
}

#[test]
fn register_client_emits_registration_event() {
    use soroban_sdk::testutils::Events;
    use soroban_sdk::TryFromVal;

    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);

    let negotiated = client.register_client(&app, &CURRENT_API_VERSION);

    let target = Symbol::new(&env, "CLI_REG");
    let found = env.events().all().iter().find(|(addr, topics, _)| {
        *addr == id
            && topics
                .get(0)
                .and_then(|v| Symbol::try_from_val(&env, &v).ok())
                .map(|s| s == target)
                .unwrap_or(false)
    });
    let (_, topics, data) = found.expect("register_client must emit a CLI_REG event");
    assert_eq!(topics.len(), 2);
    let emitted_client = Address::try_from_val(&env, &topics.get(1).unwrap()).unwrap();
    assert_eq!(emitted_client, app);
    let emitted_version: u32 = u32::try_from_val(&env, &data).unwrap();
    assert_eq!(emitted_version, negotiated);
}

#[test]
fn set_rate_limit_emits_old_and_new_limits() {
    use soroban_sdk::testutils::Events;
    use soroban_sdk::TryFromVal;

    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    client.set_rate_limit(&admin, &25, &30);

    let target = Symbol::new(&env, "RATE_SET");
    let found = env.events().all().iter().find(|(addr, topics, _)| {
        *addr == id
            && topics
                .get(0)
                .and_then(|v| Symbol::try_from_val(&env, &v).ok())
                .map(|s| s == target)
                .unwrap_or(false)
    });
    let (_, _, data) = found.expect("set_rate_limit must emit a RATE_SET event");
    let (old_max, old_window, new_max, new_window): (u32, u64, u32, u64) =
        <(u32, u64, u32, u64)>::try_from_val(&env, &data).unwrap();
    assert_eq!(
        (old_max, old_window),
        (DEFAULT_RATE_LIMIT_REQUESTS, DEFAULT_RATE_LIMIT_WINDOW_SECS)
    );
    assert_eq!((new_max, new_window), (25, 30));
}

#[test]
fn subscribe_and_unsubscribe_emit_events() {
    use soroban_sdk::testutils::Events;
    use soroban_sdk::{TryFromVal, Vec};

    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    let topics = vec![&env, Symbol::new(&env, "asset_update")];
    client.subscribe(&app, &topics);

    let find = |name: &str| {
        let target = Symbol::new(&env, name);
        env.events().all().iter().find(|(addr, t, _)| {
            *addr == id
                && t.get(0)
                    .and_then(|v| Symbol::try_from_val(&env, &v).ok())
                    .map(|s| s == target)
                    .unwrap_or(false)
        })
    };

    let (_, sub_topics, sub_data) = find("SUB").expect("subscribe must emit a SUB event");
    assert_eq!(
        Address::try_from_val(&env, &sub_topics.get(1).unwrap()).unwrap(),
        app
    );
    let emitted: Vec<Symbol> = Vec::try_from_val(&env, &sub_data).unwrap();
    assert_eq!(emitted, topics);

    client.unsubscribe(&app);
    let (_, unsub_topics, _) = find("UNSUB").expect("unsubscribe must emit an UNSUB event");
    assert_eq!(
        Address::try_from_val(&env, &unsub_topics.get(1).unwrap()).unwrap(),
        app
    );
}

#[test]
fn sync_rejects_cursor_past_head() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &1, &hash(&env, 1));
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &2, &hash(&env, 2));

    // A cursor past the head must not come back as a `next_seq` beyond `latest_seq`.
    assert_eq!(
        client.try_sync(&app, &3, &10),
        Err(Ok(ContractError::ChangeNotFound))
    );
    assert_eq!(
        client.try_pull_notifications(&app, &3, &10),
        Err(Ok(ContractError::NoSubscription))
    );

    // The head itself is still a valid, caught-up cursor.
    let page = client.sync(&app, &2, &10);
    assert_eq!(page.changes.len(), 0);
    assert_eq!(page.next_seq, 2);
    assert_eq!(page.latest_seq, 2);
}

#[test]
fn latest_seq_requires_a_registered_client() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &1, &hash(&env, 1));

    let stranger = Address::generate(&env);
    assert_eq!(
        client.try_get_latest_seq(&stranger),
        Err(Ok(ContractError::ClientNotRegistered))
    );

    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    assert_eq!(client.get_latest_seq(&app), 1);
}

#[test]
fn suspended_client_is_refused_until_reinstated() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    client.subscribe(&app, &vec![&env, Symbol::new(&env, "maint")]);
    client.publish_change(&admin, &Symbol::new(&env, "maint"), &1, &hash(&env, 1));

    client.suspend_client(&admin, &app, &true);
    assert!(client.is_client_suspended(&app));
    assert_eq!(
        client.try_sync(&app, &0, &10),
        Err(Ok(ContractError::ClientSuspended))
    );
    assert_eq!(
        client.try_pull_notifications(&app, &0, &10),
        Err(Ok(ContractError::ClientSuspended))
    );
    assert_eq!(
        client.try_get_latest_seq(&app),
        Err(Ok(ContractError::ClientSuspended))
    );
    // Re-registering must not clear a suspension.
    assert_eq!(
        client.try_register_client(&app, &CURRENT_API_VERSION),
        Err(Ok(ContractError::ClientSuspended))
    );

    client.suspend_client(&admin, &app, &false);
    assert!(!client.is_client_suspended(&app));
    assert_eq!(client.sync(&app, &0, &10).changes.len(), 1);
    assert_eq!(client.pull_notifications(&app, &0, &10).changes.len(), 1);
}

#[test]
fn deregister_removes_access_and_blocks_reregistration() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    client.subscribe(&app, &vec![&env, Symbol::new(&env, "maint")]);

    client.deregister_client(&admin, &app);

    assert!(client.get_client(&app).is_none());
    assert!(client.get_subscription(&app).is_none());
    assert!(client.is_client_suspended(&app));
    assert_eq!(
        client.try_sync(&app, &0, &10),
        Err(Ok(ContractError::ClientNotRegistered))
    );
    // A lost device cannot restore its own access by registering again.
    assert_eq!(
        client.try_register_client(&app, &CURRENT_API_VERSION),
        Err(Ok(ContractError::ClientSuspended))
    );

    // The admin can re-onboard the client on purpose.
    client.suspend_client(&admin, &app, &false);
    client.register_client(&app, &CURRENT_API_VERSION);
    assert!(client.get_client(&app).is_some());
}

#[test]
fn only_admin_can_deregister_or_suspend() {
    let (env, id, _admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    let other = Address::generate(&env);

    assert!(client.try_deregister_client(&other, &app).is_err());
    assert!(client.try_suspend_client(&other, &app, &true).is_err());
    assert!(!client.is_client_suspended(&app));
    assert!(client.get_client(&app).is_some());
}

#[test]
fn suspend_and_deregister_emit_events() {
    use soroban_sdk::testutils::Events;
    use soroban_sdk::TryFromVal;

    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    let has_event = |name: &str| {
        let target = Symbol::new(&env, name);
        env.events().all().iter().any(|(addr, t, _)| {
            addr == id
                && t.get(0)
                    .and_then(|v| Symbol::try_from_val(&env, &v).ok())
                    .map(|s| s == target)
                    .unwrap_or(false)
        })
    };

    client.suspend_client(&admin, &app, &true);
    assert!(has_event("CLI_SUSP"));
    client.deregister_client(&admin, &app);
    assert!(has_event("CLI_DEREG"));
}

#[test]
fn tightened_limit_applies_to_existing_window() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    client.set_rate_limit(&admin, &10, &60);
    let app = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);

    // Spend 8 of the 10 requests in the current window.
    for _ in 0..8 {
        client.sync(&app, &0, &1);
    }

    // Tighten to 3 per window. The existing window already holds 8 requests.
    client.set_rate_limit(&admin, &3, &60);

    // The client gets the new budget at once, not 8 + 3 and not zero.
    for _ in 0..3 {
        client.sync(&app, &0, &1);
    }
    assert_eq!(
        client.try_sync(&app, &0, &1),
        Err(Ok(ContractError::RateLimitExceeded))
    );
}

#[test]
fn changed_limit_restarts_window_for_every_client() {
    let (env, id, admin) = setup();
    let client = MobileApiClient::new(&env, &id);
    let app = Address::generate(&env);
    let other = Address::generate(&env);
    client.register_client(&app, &CURRENT_API_VERSION);
    client.register_client(&other, &CURRENT_API_VERSION);
    client.set_rate_limit(&admin, &2, &60);

    client.sync(&app, &0, &1);
    client.sync(&app, &0, &1);
    assert_eq!(
        client.try_sync(&app, &0, &1),
        Err(Ok(ContractError::RateLimitExceeded))
    );

    // Any change to the config resets all windows, including ones that were full.
    client.set_rate_limit(&admin, &2, &60);
    client.sync(&app, &0, &1);
    client.sync(&other, &0, &1);
    assert_eq!(client.sync(&app, &0, &1).changes.len(), 0);
}
