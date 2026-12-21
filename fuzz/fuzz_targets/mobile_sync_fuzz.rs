//! Fuzz target for the mobile sync cursor (`sync` and `pull_notifications`).
//!
//! `read_page` has three exits: a full resync when the cursor predates the
//! retained log, a stop at the page limit or scan cap, and a missing-change
//! error. Cursor arithmetic uses `saturating_add`, so arbitrary `since_seq`
//! values near `u64::MAX` must not walk past the head or into pruned records.
//!
//! This target publishes a random number of changes (enough to prune the log
//! at times), then issues `sync` and `pull_notifications` calls with arbitrary
//! cursors and limits. After every successful read it asserts:
//!
//!   * **the cursor never moves backwards** — `next_seq >= since_seq`;
//!   * **the cursor never exceeds the head** — `next_seq <= latest_seq`;
//!   * **pages respect their bounds** — at most `limit` changes, at most
//!     `MAX_SCAN_PER_CALL` sequence numbers consumed per call, and every
//!     returned change lies in `(since_seq, next_seq]` with strictly increasing
//!     sequence numbers;
//!   * **filtering is honoured** — `pull_notifications` returns only subscribed
//!     kinds;
//!   * **a full resync returns no changes** and points at `latest_seq`;
//!   * **errors are the expected ones** — `ChangeNotFound` only for a cursor
//!     past the head, and `InvalidLimit` only for out-of-range limits.
//!
//! # Usage
//!
//! ```bash
//! cd fuzz && cargo fuzz run mobile_sync_fuzz -- -max_total_time=600
//! ```

#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;

use mobile_api_contract::{
    ContractError, MobileApi, MobileApiClient, SyncPage, MAX_PAGE_SIZE, MAX_SCAN_PER_CALL,
};
use soroban_sdk::testutils::Address as _;
use soroban_sdk::{vec, Address, BytesN, Env, Symbol};
use std::vec::Vec;

/// Cap on operations per iteration so each run stays bounded.
const MAX_OPS: usize = 48;
/// Cap on changes published per iteration. Enough to prune the log when it is
/// combined with small retention tests, while keeping each run fast.
const MAX_PUBLISH_PER_ITER: u32 = 300;
/// Kinds used for publishing. `pull_notifications` subscribes to the first two.
const KINDS: [&str; 3] = ["maint", "asset", "lien"];

#[derive(Arbitrary, Debug)]
enum Op {
    /// Publish one change of kind `KINDS[kind % 3]`.
    Publish { kind: u8, asset_id: u64 },
    /// `sync` with an arbitrary cursor and limit.
    Sync { since_seq: u64, limit: u32 },
    /// `pull_notifications` with an arbitrary cursor and limit.
    Pull { since_seq: u64, limit: u32 },
    /// `sync` with a cursor `back` steps behind the head.
    SyncNearHead { back: u8, limit: u32 },
}

#[derive(Arbitrary, Debug)]
struct Input {
    ops: Vec<Op>,
}

fn hash(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

/// Checks one successful page against the cursor invariants. `filter` is
/// `Some` for subscription pulls.
fn check_page(page: &SyncPage, since: u64, limit: u32, filter: Option<&[Symbol]>) {
    assert!(
        page.next_seq >= since,
        "cursor moved backwards: since={since} next={}",
        page.next_seq
    );
    assert!(
        page.next_seq <= page.latest_seq,
        "cursor past head: next={} latest={}",
        page.next_seq,
        page.latest_seq
    );
    assert!(
        page.next_seq - since <= MAX_SCAN_PER_CALL,
        "scan cap exceeded: since={since} next={}",
        page.next_seq
    );

    if page.full_resync_required {
        assert_eq!(page.changes.len(), 0, "resync page must carry no changes");
        assert_eq!(
            page.next_seq, page.latest_seq,
            "resync must restart at head"
        );
        return;
    }

    assert!(
        page.changes.len() <= limit,
        "page exceeded limit: {} > {limit}",
        page.changes.len()
    );

    let mut prev = since;
    for change in page.changes.iter() {
        assert!(change.seq > prev, "changes not strictly increasing");
        assert!(change.seq <= page.next_seq, "change beyond next_seq");
        prev = change.seq;
        if let Some(topics) = filter {
            assert!(
                topics.contains(&change.kind),
                "pull returned an unsubscribed kind"
            );
        }
    }
}

fn assert_limit_error(limit: u32) {
    assert!(
        limit == 0 || limit > MAX_PAGE_SIZE,
        "InvalidLimit for valid limit {limit}"
    );
}

fuzz_target!(|input: Input| {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(MobileApi, ());
    let client = MobileApiClient::new(&env, &id);

    let admin = Address::generate(&env);
    client.initialize(&admin);
    // Keep the request budget out of the way: this target checks cursors, not limits.
    client.set_rate_limit(&admin, &10_000, &86_400);

    let app = Address::generate(&env);
    client.register_client(&app, &2);
    let subscribed: [Symbol; 2] = [Symbol::new(&env, KINDS[0]), Symbol::new(&env, KINDS[1])];
    client.subscribe(
        &app,
        &vec![&env, subscribed[0].clone(), subscribed[1].clone()],
    );

    let mut published: u32 = 0;
    let mut latest: u64 = 0;

    for op in input.ops.iter().take(MAX_OPS) {
        match *op {
            Op::Publish { kind, asset_id } => {
                if published >= MAX_PUBLISH_PER_ITER {
                    continue;
                }
                let k = Symbol::new(&env, KINDS[(kind as usize) % KINDS.len()]);
                latest = client.publish_change(
                    &admin,
                    &k,
                    &asset_id,
                    &hash(&env, (asset_id % 251) as u8),
                );
                published += 1;
            }
            Op::Sync { since_seq, limit } => match client.try_sync(&app, &since_seq, &limit) {
                Ok(Ok(page)) => check_page(&page, since_seq, limit, None),
                Err(Ok(ContractError::InvalidLimit)) => assert_limit_error(limit),
                Err(Ok(ContractError::ChangeNotFound)) => {
                    assert!(since_seq > latest, "ChangeNotFound for in-range cursor");
                }
                other => panic!("unexpected sync result: {other:?}"),
            },
            Op::Pull { since_seq, limit } => {
                match client.try_pull_notifications(&app, &since_seq, &limit) {
                    Ok(Ok(page)) => check_page(&page, since_seq, limit, Some(&subscribed)),
                    Err(Ok(ContractError::InvalidLimit)) => assert_limit_error(limit),
                    Err(Ok(ContractError::ChangeNotFound)) => {
                        assert!(since_seq > latest, "ChangeNotFound for in-range cursor");
                    }
                    other => panic!("unexpected pull result: {other:?}"),
                }
            }
            Op::SyncNearHead { back, limit } => {
                let since = latest.saturating_sub(back as u64);
                match client.try_sync(&app, &since, &limit) {
                    Ok(Ok(page)) => check_page(&page, since, limit, None),
                    Err(Ok(ContractError::InvalidLimit)) => assert_limit_error(limit),
                    other => panic!("unexpected near-head sync result: {other:?}"),
                }
            }
        }
    }
});
