//! Mobile-facing sync and notification API.
//!
//! Mobile clients cannot hold a long-lived connection to the chain, so this
//! contract exposes a bounded, cursor-based change feed that a client can
//! poll after coming back online. Its design goals map to the mobile tasks:
//!
//! * **Small payloads** – a change is a fixed-size record (kind, asset id,
//!   32-byte payload hash, timestamp). Clients fetch full details from the
//!   off-chain API only when they need them.
//! * **Push notifications** – on-chain code cannot push. Every published change
//!   emits a `CHANGE` event for an off-chain relay (which pushes to devices),
//!   and clients can pull only the topics they subscribed to via
//!   `pull_notifications`.
//! * **Offline-first sync** – each change has a monotonic sequence number.
//!   A client stores its last cursor and calls `sync` to catch up. If it has
//!   been away longer than the retained log, `full_resync_required` tells it
//!   to fetch a full snapshot instead.
//! * **Rate limiting** – every read/subscribe call is counted in a sliding
//!   window per registered client, so bursts across a window boundary are
//!   still limited. Clients must authenticate, so limits cannot be bypassed by
//!   changing the call arguments.
//! * **API versioning** – clients register the version they speak. The server
//!   answers with the negotiated version (the lower of the two) and rejects
//!   versions below `MIN_API_VERSION`.

#![no_std]

use shared::error::SharedContractError;
use shared::{extend_persistent_ttl, TTL_TARGET, TTL_THRESHOLD};
use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, Address, BytesN, Env, Symbol, Vec,
};

/// Highest API version this server speaks.
pub const CURRENT_API_VERSION: u32 = 2;
/// Oldest API version still accepted from clients.
pub const MIN_API_VERSION: u32 = 1;
/// Number of change records retained on-chain. Older records are pruned.
pub const MAX_CHANGE_LOG_ENTRIES: u64 = 1_000;
/// Largest page a single `sync` / `pull_notifications` call may return.
pub const MAX_PAGE_SIZE: u32 = 100;
/// Upper bound on sequence numbers examined by one `pull_notifications` call.
/// Filtering can skip many records, so this keeps a call's cost bounded.
pub const MAX_SCAN_PER_CALL: u64 = 200;
/// Maximum number of topics a client may subscribe to.
pub const MAX_SUBSCRIPTION_TOPICS: u32 = 16;
pub const DEFAULT_RATE_LIMIT_REQUESTS: u32 = 60;
pub const DEFAULT_RATE_LIMIT_WINDOW_SECS: u64 = 60;
pub const MAX_RATE_LIMIT_REQUESTS: u32 = 10_000;
pub const MAX_RATE_LIMIT_WINDOW_SECS: u64 = 86_400;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ContractError {
    NotInitialized = 1,
    AlreadyInitialized = 2,
    UnauthorizedAdmin = 3,
    /// The caller has not registered a client with `register_client`.
    ClientNotRegistered = 4,
    /// The client's API version is older than `MIN_API_VERSION`.
    UnsupportedApiVersion = 5,
    /// The client exceeded its request budget for the current window.
    RateLimitExceeded = 6,
    /// `limit` was zero or above `MAX_PAGE_SIZE`.
    InvalidLimit = 7,
    /// Subscription list was empty or longer than `MAX_SUBSCRIPTION_TOPICS`.
    InvalidTopics = 8,
    /// Rate-limit settings were outside their allowed bounds.
    InvalidRateLimitConfig = 9,
    /// The requested change is outside the retained log.
    ChangeNotFound = 10,
    /// `pull_notifications` was called without a subscription.
    NoSubscription = 11,
    /// The contract is paused by the admin. Writes and change reads are refused.
    Paused = 12,
    /// The client was suspended or deregistered by the admin and may not use the API.
    ClientSuspended = 13,
}

impl From<SharedContractError> for ContractError {
    fn from(e: SharedContractError) -> Self {
        match e {
            SharedContractError::NotInitialized => ContractError::NotInitialized,
            SharedContractError::AlreadyInitialized => ContractError::AlreadyInitialized,
            SharedContractError::UnauthorizedAdmin => ContractError::UnauthorizedAdmin,
            _ => ContractError::UnauthorizedAdmin,
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeRecord {
    pub seq: u64,
    /// Kind of change, e.g. `maint`, `asset`, `lien`. Used for subscription filtering.
    pub kind: Symbol,
    pub asset_id: u64,
    /// Hash of the full off-chain payload; keeps this record small.
    pub payload_hash: BytesN<32>,
    pub ledger_ts: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientInfo {
    pub address: Address,
    /// Negotiated API version (the lower of client and server versions).
    pub api_version: u32,
    pub registered_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApiVersionInfo {
    pub current: u32,
    pub minimum: u32,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateLimitConfig {
    pub max_requests: u32,
    pub window_secs: u64,
}

/// A page of changes plus the cursor the client should send next time.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyncPage {
    pub changes: Vec<ChangeRecord>,
    /// Pass this as `since_seq` on the next call.
    pub next_seq: u64,
    pub latest_seq: u64,
    /// True when the client's cursor is older than the retained log. The client
    /// must reload a full snapshot and restart from `latest_seq`.
    pub full_resync_required: bool,
}

/// One page of the current-state snapshot. See `get_snapshot_page`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SnapshotPage {
    /// Latest change record for each asset in this page, in index order.
    pub entries: Vec<ChangeRecord>,
    /// Pass as `cursor` on the next call. Only meaningful when `done` is false.
    pub next_cursor: u32,
    /// Latest sequence number when this page was served. The client takes the
    /// value from its first page (`cursor == 0`) as the `since_seq` for catch-up.
    pub latest_seq: u64,
    /// True when this page reaches the end of the snapshot.
    pub done: bool,
}

/// Per-client rate-limit state: the current fixed window and the one before it.
/// The two counts give a sliding-window estimate (issue #2146).
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RateWindow {
    pub window_start: u64,
    /// Requests counted in the current window.
    pub count: u32,
    /// Config epoch the window was counted under. A window from an older epoch
    /// is stale, so a new `set_rate_limit` takes effect immediately.
    pub epoch: u64,
    /// Requests counted in the window immediately before `window_start`.
    pub prev_count: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
enum DataKey {
    Admin,
    RateLimit,
    RateEpoch,
    LatestSeq,
    FirstSeq,
    Change(u64),
    Client(Address),
    Subscription(Address),
    Window(Address),
    /// Set to `true` while a client is suspended, or after it was deregistered.
    Suspended(Address),
    /// Latest change record for an asset. Kept after the change log is pruned,
    /// so a snapshot does not depend on the retained history.
    AssetState(u64),
    /// Append-only list of asset ids, one per asset that has ever changed.
    /// Snapshot paging walks this list, so pages never skip or repeat an asset.
    AssetIndex(u32),
    /// Number of entries in the asset index.
    AssetCount,
    /// Set by `pause`, cleared by `unpause`.
    Paused,
}

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_TARGET);
}

fn latest_seq(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::LatestSeq)
        .unwrap_or(0)
}

fn is_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

fn ensure_not_paused(env: &Env) -> Result<(), ContractError> {
    if is_paused(env) {
        return Err(ContractError::Paused);
    }
    Ok(())
}

fn asset_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::AssetCount)
        .unwrap_or(0)
}

fn first_seq(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::FirstSeq)
        .unwrap_or(1)
}

fn rate_limit_config(env: &Env) -> RateLimitConfig {
    env.storage()
        .instance()
        .get(&DataKey::RateLimit)
        .unwrap_or(RateLimitConfig {
            max_requests: DEFAULT_RATE_LIMIT_REQUESTS,
            window_secs: DEFAULT_RATE_LIMIT_WINDOW_SECS,
        })
}

fn rate_epoch(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::RateEpoch)
        .unwrap_or(0)
}

fn require_admin(env: &Env, admin: &Address) -> Result<(), ContractError> {
    let stored: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(ContractError::NotInitialized)?;
    shared::require_admin(admin, &stored).map_err(ContractError::from)
}

fn require_registered(env: &Env, client: &Address) -> Result<ClientInfo, ContractError> {
    let key = DataKey::Client(client.clone());
    let info: ClientInfo = env
        .storage()
        .persistent()
        .get(&key)
        .ok_or(ContractError::ClientNotRegistered)?;
    extend_persistent_ttl(env, key);
    Ok(info)
}

fn is_suspended(env: &Env, client: &Address) -> bool {
    env.storage()
        .persistent()
        .get(&DataKey::Suspended(client.clone()))
        .unwrap_or(false)
}

/// A registered client that is not suspended. Client-facing calls use this.
fn require_active(env: &Env, client: &Address) -> Result<ClientInfo, ContractError> {
    let info = require_registered(env, client)?;
    if is_suspended(env, client) {
        return Err(ContractError::ClientSuspended);
    }
    Ok(info)
}

/// Counts one request against the client's sliding window. Fails once the
/// estimated request count reaches the budget.
///
/// Windows sit on a fixed grid of `window_secs`. The estimate weights the
/// previous window by how much of it still overlaps the last `window_secs`:
///
/// `estimate = prev_count * (window_secs - elapsed) / window_secs + count`
///
/// A burst at the end of one window therefore still counts against the start
/// of the next, so a client cannot get two full budgets across a boundary.
fn consume_rate_limit(env: &Env, client: &Address) -> Result<(), ContractError> {
    let cfg = rate_limit_config(env);
    let now = env.ledger().timestamp();
    let current_start = now - now % cfg.window_secs;
    let epoch = rate_epoch(env);
    let key = DataKey::Window(client.clone());
    let mut window: RateWindow = env.storage().persistent().get(&key).unwrap_or(RateWindow {
        window_start: current_start,
        count: 0,
        prev_count: 0,
        epoch,
    });

    // A window counted under an older config epoch is discarded, so tightening the
    // limit takes effect immediately and cannot strand a client.
    if window.epoch != epoch {
        window = RateWindow {
            window_start: current_start,
            count: 0,
            prev_count: 0,
            epoch,
        };
    }

    // Roll forward when `now` is in a later window. Only the window directly
    // before the current one still counts; anything older has no weight.
    if window.window_start != current_start {
        window.prev_count = if current_start.saturating_sub(window.window_start) == cfg.window_secs {
            window.count
        } else {
            0
        };
        window.count = 0;
        window.window_start = current_start;
    }

    let elapsed = now - window.window_start;
    let previous_weight = u64::from(window.prev_count) * (cfg.window_secs - elapsed)
        / cfg.window_secs;
    let estimate = previous_weight + u64::from(window.count);
    if estimate >= u64::from(cfg.max_requests) {
        return Err(ContractError::RateLimitExceeded);
    }

    window.count += 1;
    env.storage().persistent().set(&key, &window);
    extend_persistent_ttl(env, key);
    Ok(())
}

fn matches_topics(change: &ChangeRecord, topics: &Option<Vec<Symbol>>) -> bool {
    match topics {
        None => true,
        Some(list) => list.iter().any(|t| t == change.kind),
    }
}

/// Reads a page of changes after `since_seq`.
///
/// `topics` filters the results when present. Scanning stops at `limit`
/// matches or `max_scan` examined sequence numbers, whichever comes first, and
/// `next_seq` marks how far the scan got.
///
/// A sequence number inside the retained range with no stored record (a gap)
/// is skipped and reported with a `GAP` event carrying the sequence number.
/// It counts toward `max_scan` like any other entry, so a gap can never stall
/// the cursor.
fn read_page(
    env: &Env,
    since_seq: u64,
    limit: u32,
    topics: Option<Vec<Symbol>>,
    max_scan: u64,
) -> Result<SyncPage, ContractError> {
    let latest = latest_seq(env);
    let first = first_seq(env);
    let mut changes = Vec::new(env);

    // The client's cursor points before the retained log, so changes were lost.
    if since_seq.saturating_add(1) < first {
        return Ok(SyncPage {
            changes,
            next_seq: latest,
            latest_seq: latest,
            full_resync_required: true,
        });
    }

    // A cursor past the head refers to a change that does not exist yet. Echoing
    // it back as `next_seq` would report a position beyond `latest_seq`.
    if since_seq > latest {
        return Err(ContractError::ChangeNotFound);
    }

    let mut cursor = since_seq;
    let mut seq = since_seq.saturating_add(1);
    let mut scanned = 0u64;
    while seq <= latest && changes.len() < limit && scanned < max_scan {
        match env
            .storage()
            .persistent()
            .get::<_, ChangeRecord>(&DataKey::Change(seq))
        {
            Some(change) => {
                if matches_topics(&change, &topics) {
                    changes.push_back(change);
                }
            }
            None => {
                env.events()
                    .publish((soroban_sdk::symbol_short!("GAP"),), seq);
            }
        }
        cursor = seq;
        seq += 1;
        scanned += 1;
    }

    Ok(SyncPage {
        changes,
        next_seq: cursor,
        latest_seq: latest,
        full_resync_required: false,
    })
}

fn validate_limit(limit: u32) -> Result<(), ContractError> {
    if limit == 0 || limit > MAX_PAGE_SIZE {
        return Err(ContractError::InvalidLimit);
    }
    Ok(())
}

#[contract]
pub struct MobileApi;

#[contractimpl]
impl MobileApi {
    /// One-time setup. The admin is the only account allowed to publish changes
    /// and to change rate-limit settings.
    pub fn initialize(env: Env, admin: Address) -> Result<(), ContractError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(ContractError::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::LatestSeq, &0u64);
        env.storage().instance().set(&DataKey::FirstSeq, &1u64);
        env.storage().instance().set(
            &DataKey::RateLimit,
            &RateLimitConfig {
                max_requests: DEFAULT_RATE_LIMIT_REQUESTS,
                window_secs: DEFAULT_RATE_LIMIT_WINDOW_SECS,
            },
        );
        bump_instance(&env);
        Ok(())
    }

    /// Versions this server supports.
    pub fn get_version_info(_env: Env) -> ApiVersionInfo {
        ApiVersionInfo {
            current: CURRENT_API_VERSION,
            minimum: MIN_API_VERSION,
        }
    }

    /// Registers (or re-registers) a client and returns the negotiated API version.
    ///
    /// Re-registering with a new version updates the stored version. Clients
    /// must register before calling `sync`, `pull_notifications` or `subscribe`.
    pub fn register_client(
        env: Env,
        client: Address,
        api_version: u32,
    ) -> Result<u32, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        // Suspension and deregistration are admin decisions. Re-registering must not undo them.
        if is_suspended(&env, &client) {
            return Err(ContractError::ClientSuspended);
        }
        if api_version < MIN_API_VERSION {
            return Err(ContractError::UnsupportedApiVersion);
        }
        let negotiated = api_version.min(CURRENT_API_VERSION);
        let key = DataKey::Client(client.clone());
        let info = ClientInfo {
            address: client.clone(),
            api_version: negotiated,
            registered_at: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&key, &info);
        extend_persistent_ttl(&env, key);
        // Audit trail: lets operators see when each client was onboarded.
        env.events().publish(
            (soroban_sdk::symbol_short!("CLI_REG"), client),
            negotiated,
        );
        Ok(negotiated)
    }

    pub fn get_client(env: Env, client: Address) -> Option<ClientInfo> {
        env.storage().persistent().get(&DataKey::Client(client))
    }

    /// Removes a client's registration, subscription and rate window. Admin only.
    ///
    /// The client is also blocked from registering again until the admin
    /// lifts the block with `suspend_client(admin, client, false)`. Without
    /// that block, a lost device could re-register itself.
    pub fn deregister_client(env: Env, admin: Address, client: Address) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        env.storage()
            .persistent()
            .remove(&DataKey::Client(client.clone()));
        env.storage()
            .persistent()
            .remove(&DataKey::Subscription(client.clone()));
        env.storage()
            .persistent()
            .remove(&DataKey::Window(client.clone()));
        let key = DataKey::Suspended(client.clone());
        env.storage().persistent().set(&key, &true);
        extend_persistent_ttl(&env, key);
        env.events()
            .publish((soroban_sdk::symbol_short!("CLI_DEREG"), client), ());
        Ok(())
    }

    /// Suspends (`suspended = true`) or reinstates (`false`) a client. Admin only.
    ///
    /// A suspended client gets `ClientSuspended` from every client call, including
    /// `sync` and `pull_notifications`. Its registration and subscription are kept,
    /// so reinstating it restores access without re-onboarding.
    pub fn suspend_client(
        env: Env,
        admin: Address,
        client: Address,
        suspended: bool,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        let key = DataKey::Suspended(client.clone());
        if suspended {
            env.storage().persistent().set(&key, &true);
            extend_persistent_ttl(&env, key);
        } else {
            env.storage().persistent().remove(&key);
        }
        env.events()
            .publish((soroban_sdk::symbol_short!("CLI_SUSP"), client), suspended);
        Ok(())
    }

    /// Whether the client is currently suspended or deregistered.
    pub fn is_client_suspended(env: Env, client: Address) -> bool {
        is_suspended(&env, &client)
    }

    /// Sets the per-client request budget. Admin only.
    ///
    /// Every client's current window restarts under the new settings, so a
    /// tightened limit applies at once rather than after the old window expires.
    pub fn set_rate_limit(
        env: Env,
        admin: Address,
        max_requests: u32,
        window_secs: u64,
    ) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        if max_requests == 0
            || max_requests > MAX_RATE_LIMIT_REQUESTS
            || window_secs == 0
            || window_secs > MAX_RATE_LIMIT_WINDOW_SECS
        {
            return Err(ContractError::InvalidRateLimitConfig);
        }
        let previous = rate_limit_config(&env);
        env.storage().instance().set(
            &DataKey::RateLimit,
            &RateLimitConfig {
                max_requests,
                window_secs,
            },
        );
        // Bumping the epoch invalidates every client's current window.
        env.storage()
            .instance()
            .set(&DataKey::RateEpoch, &(rate_epoch(&env) + 1));
        // Audit trail: reconstructs the limit history from events alone.
        env.events().publish(
            (soroban_sdk::symbol_short!("RATE_SET"),),
            (
                previous.max_requests,
                previous.window_secs,
                max_requests,
                window_secs,
            ),
        );
        Ok(())
    }

    /// Stops writes and change reads. Admin only.
    ///
    /// While paused, `register_client`, `publish_change`, `subscribe`,
    /// `add_topics`, `remove_topics`, `unsubscribe`, `sync`,
    /// `pull_notifications` and `get_snapshot_page` fail with `Paused`.
    pub fn pause(env: Env, admin: Address) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        env.storage().instance().set(&DataKey::Paused, &true);
        bump_instance(&env);
        env.events()
            .publish((soroban_sdk::symbol_short!("PAUSED"),), admin);
        Ok(())
    }

    /// Lifts a pause set by `pause`. Admin only.
    pub fn unpause(env: Env, admin: Address) -> Result<(), ContractError> {
        require_admin(&env, &admin)?;
        env.storage().instance().set(&DataKey::Paused, &false);
        bump_instance(&env);
        env.events()
            .publish((soroban_sdk::symbol_short!("UNPAUSED"),), admin);
        Ok(())
    }

    pub fn is_paused(env: Env) -> bool {
        is_paused(&env)
    }

    pub fn get_rate_limit(env: Env) -> RateLimitConfig {
        rate_limit_config(&env)
    }

    /// Publishes a change to the feed. Admin only.
    ///
    /// Returns the new sequence number and emits a `CHANGE` event carrying
    /// `(asset_id, seq)` for the off-chain push relay.
    pub fn publish_change(
        env: Env,
        admin: Address,
        kind: Symbol,
        asset_id: u64,
        payload_hash: BytesN<32>,
    ) -> Result<u64, ContractError> {
        require_admin(&env, &admin)?;
        ensure_not_paused(&env)?;

        let seq = latest_seq(&env) + 1;
        let change = ChangeRecord {
            seq,
            kind,
            asset_id,
            payload_hash,
            ledger_ts: env.ledger().timestamp(),
        };
        let key = DataKey::Change(seq);
        env.storage().persistent().set(&key, &change);
        extend_persistent_ttl(&env, key);
        env.storage().instance().set(&DataKey::LatestSeq, &seq);

        // Keep the current state per asset so snapshots survive pruning.
        let state_key = DataKey::AssetState(asset_id);
        if !env.storage().persistent().has(&state_key) {
            let count = asset_count(&env);
            let index_key = DataKey::AssetIndex(count);
            env.storage().persistent().set(&index_key, &asset_id);
            extend_persistent_ttl(&env, index_key);
            env.storage()
                .instance()
                .set(&DataKey::AssetCount, &(count + 1));
        }
        env.storage().persistent().set(&state_key, &change);
        extend_persistent_ttl(&env, state_key);

        // Prune the oldest record once the log is full. Clients whose cursor
        // falls behind the pruned range get `full_resync_required`.
        let mut first = first_seq(&env);
        if seq + 1 - first > MAX_CHANGE_LOG_ENTRIES {
            env.storage().persistent().remove(&DataKey::Change(first));
            first += 1;
            env.storage().instance().set(&DataKey::FirstSeq, &first);
        }

        env.events()
            .publish((soroban_sdk::symbol_short!("CHANGE"), asset_id), seq);
        bump_instance(&env);
        Ok(seq)
    }

    /// Returns the newest sequence number. Registered clients only.
    ///
    /// The head is the total number of changes ever published, which reveals
    /// platform activity to outsiders, so the call requires a registered client
    /// and counts against its rate limit.
    pub fn get_latest_seq(env: Env, client: Address) -> Result<u64, ContractError> {
        client.require_auth();
        require_active(&env, &client)?;
        consume_rate_limit(&env, &client)?;
        Ok(latest_seq(&env))
    }

    /// Returns one retained change record.
    pub fn get_change(env: Env, seq: u64) -> Result<ChangeRecord, ContractError> {
        if seq < first_seq(&env) || seq > latest_seq(&env) {
            return Err(ContractError::ChangeNotFound);
        }
        env.storage()
            .persistent()
            .get(&DataKey::Change(seq))
            .ok_or(ContractError::ChangeNotFound)
    }

    /// Catch-up sync for offline-first clients. Returns every change after
    /// `since_seq`, up to `limit`.
    pub fn sync(
        env: Env,
        client: Address,
        since_seq: u64,
        limit: u32,
    ) -> Result<SyncPage, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        // Validate before charging, so a malformed request does not use up quota (issue #2147).
        validate_limit(limit)?;
        consume_rate_limit(&env, &client)?;
        read_page(&env, since_seq, limit, None, MAX_SCAN_PER_CALL)
    }

    /// Subscribes the client to a set of change kinds. Replaces any earlier subscription.
    pub fn subscribe(env: Env, client: Address, topics: Vec<Symbol>) -> Result<(), ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        // Validate before charging, so a malformed request does not use up quota (issue #2147).
        if topics.is_empty() || topics.len() > MAX_SUBSCRIPTION_TOPICS {
            return Err(ContractError::InvalidTopics);
        }
        consume_rate_limit(&env, &client)?;
        let key = DataKey::Subscription(client.clone());
        env.storage().persistent().set(&key, &topics);
        extend_persistent_ttl(&env, key);
        env.events().publish(
            (soroban_sdk::symbol_short!("SUB"), client),
            topics,
        );
        Ok(())
    }

    /// Returns one page of the current-state snapshot, for clients that have
    /// lost their history.
    ///
    /// Each entry is the latest change for one asset. Walk the pages by passing
    /// `next_cursor` back until `done` is true. Entries carry their `seq`, so
    /// the client keeps whichever record has the higher `seq` when it applies
    /// them. Then it calls `sync` from the `latest_seq` of the first page to
    /// catch up. See the resync protocol in `docs/mobile-api.md`.
    pub fn get_snapshot_page(
        env: Env,
        client: Address,
        cursor: u32,
        limit: u32,
    ) -> Result<SnapshotPage, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        consume_rate_limit(&env, &client)?;
        validate_limit(limit)?;

        let total = asset_count(&env);
        let mut entries = Vec::new(&env);
        let mut idx = cursor;
        while idx < total && entries.len() < limit {
            let asset_id: u64 = env
                .storage()
                .persistent()
                .get(&DataKey::AssetIndex(idx))
                .ok_or(ContractError::ChangeNotFound)?;
            let state: ChangeRecord = env
                .storage()
                .persistent()
                .get(&DataKey::AssetState(asset_id))
                .ok_or(ContractError::ChangeNotFound)?;
            entries.push_back(state);
            idx += 1;
        }

        Ok(SnapshotPage {
            entries,
            next_cursor: idx,
            latest_seq: latest_seq(&env),
            done: idx >= total,
        })
    }

    /// Adds topics to the client's subscription and returns the full list.
    ///
    /// Only the named topics change, so a stale client cannot drop topics that
    /// another device added. Topics already subscribed are ignored. Creates the
    /// subscription if none exists.
    pub fn add_topics(
        env: Env,
        client: Address,
        topics: Vec<Symbol>,
    ) -> Result<Vec<Symbol>, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        consume_rate_limit(&env, &client)?;
        if topics.is_empty() {
            return Err(ContractError::InvalidTopics);
        }
        let key = DataKey::Subscription(client.clone());
        let mut current: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&key)
            .unwrap_or(Vec::new(&env));
        for topic in topics.iter() {
            if !current.contains(&topic) {
                current.push_back(topic);
            }
        }
        if current.len() > MAX_SUBSCRIPTION_TOPICS {
            return Err(ContractError::InvalidTopics);
        }
        env.storage().persistent().set(&key, &current);
        extend_persistent_ttl(&env, key);
        env.events().publish(
            (soroban_sdk::symbol_short!("SUB_ADD"), client),
            current.clone(),
        );
        Ok(current)
    }

    /// Removes topics from the client's subscription and returns what remains.
    ///
    /// Only the named topics change. Topics that are not subscribed are ignored.
    /// Removing the last topic deletes the subscription, as `unsubscribe` does.
    /// Fails with `NoSubscription` when the client has no subscription.
    pub fn remove_topics(
        env: Env,
        client: Address,
        topics: Vec<Symbol>,
    ) -> Result<Vec<Symbol>, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        consume_rate_limit(&env, &client)?;
        if topics.is_empty() {
            return Err(ContractError::InvalidTopics);
        }
        let key = DataKey::Subscription(client.clone());
        let current: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&key)
            .ok_or(ContractError::NoSubscription)?;
        let mut remaining = Vec::new(&env);
        for topic in current.iter() {
            if !topics.contains(&topic) {
                remaining.push_back(topic);
            }
        }
        if remaining.is_empty() {
            env.storage().persistent().remove(&key);
        } else {
            env.storage().persistent().set(&key, &remaining);
            extend_persistent_ttl(&env, key);
        }
        env.events().publish(
            (soroban_sdk::symbol_short!("SUB_DEL"), client),
            remaining.clone(),
        );
        Ok(remaining)
    }

    pub fn unsubscribe(env: Env, client: Address) -> Result<(), ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        env.storage()
            .persistent()
            .remove(&DataKey::Subscription(client.clone()));
        env.events()
            .publish((soroban_sdk::symbol_short!("UNSUB"), client), ());
        Ok(())
    }

    pub fn get_subscription(env: Env, client: Address) -> Option<Vec<Symbol>> {
        env.storage()
            .persistent()
            .get(&DataKey::Subscription(client))
    }

    /// Pulls only the changes matching the client's subscription, after `since_seq`.
    ///
    /// Scans at most `MAX_SCAN_PER_CALL` sequence numbers per call. When the
    /// page is empty but `next_seq < latest_seq`, call again with `next_seq`.
    pub fn pull_notifications(
        env: Env,
        client: Address,
        since_seq: u64,
        limit: u32,
    ) -> Result<SyncPage, ContractError> {
        client.require_auth();
        ensure_not_paused(&env)?;
        require_active(&env, &client)?;
        // Validate and look up the subscription before charging the window (issue #2147).
        validate_limit(limit)?;
        let topics: Vec<Symbol> = env
            .storage()
            .persistent()
            .get(&DataKey::Subscription(client.clone()))
            .ok_or(ContractError::NoSubscription)?;
        consume_rate_limit(&env, &client)?;
        read_page(&env, since_seq, limit, Some(topics), MAX_SCAN_PER_CALL)
    }
}

#[cfg(test)]
mod test;
