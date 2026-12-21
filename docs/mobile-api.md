# Mobile API (`contracts/mobile-api`)

> **Last updated:** 2026-12-17 · **Doc version:** 0.1.0

Mobile clients need to stay in sync with on-chain state without holding a
connection to the chain. The `mobile-api` contract provides the on-chain part of
that: a bounded change feed, cursor-based sync, topic subscriptions, rate limits,
and API version negotiation. Heavy payloads stay off-chain, referenced by hash.

## Flow

1. **Register** – the app calls `register_client(client, api_version)`. The
   response is the negotiated version: the lower of the app's version and
   `CURRENT_API_VERSION`. Versions below `MIN_API_VERSION` are rejected with
   `UnsupportedApiVersion`.
2. **Publish** – the platform (admin key or relayer) calls
   `publish_change(admin, kind, asset_id, payload_hash)`. Each change gets the
   next sequence number and emits a `CHANGE` event `(asset_id) -> seq`.
3. **Push** – an off-chain relay listens for `CHANGE` events and sends device
   push notifications. Contracts cannot push, so this relay is required.
4. **Sync** – on launch or reconnect, the app calls `sync(client, since_seq, limit)`
   with its stored cursor and applies each change. It saves `next_seq` as its new cursor.
5. **Notifications** – after `subscribe(client, topics)`, the app can call
   `pull_notifications` to get only the change kinds it cares about.

## Offline-first behaviour

- Each change has a monotonic `seq`. The client's cursor is the last `seq` it
  applied, so syncing is idempotent.
- The contract keeps the most recent `MAX_CHANGE_LOG_ENTRIES` (1000) changes.
  If a client's cursor falls before that window, `sync` returns
  `full_resync_required = true` with no changes. The client follows the resync
  protocol below.
- A cursor *past* `latest_seq` is rejected with `ChangeNotFound`. It never
  produces a `next_seq` beyond the head.

## Head visibility

`get_latest_seq` returns the total number of changes ever published, which
shows platform activity to anyone who reads it. The call therefore requires
a registered client. It also counts against that client's rate limit, the same
as `sync`. Unregistered callers get `ClientNotRegistered`.

## Revocation

The admin can cut off a client that is lost or compromised:

- `suspend_client(admin, client, true)` blocks every client call with
  `ClientSuspended`, including `sync`, `pull_notifications`, `subscribe`,
  `unsubscribe`, `get_latest_seq` and re-registration. The registration and
  subscription are kept. `suspend_client(admin, client, false)` reinstates it.
- `deregister_client(admin, client)` removes the registration, subscription
  and rate window, and blocks re-registration. Without that block, a lost device
  could register itself again. Only an admin can lift it, with
  `suspend_client(admin, client, false)`, and then the client must register again.

Both emit an event (`CLI_SUSP` with the new flag, `CLI_DEREG`) so operators can
audit access changes. `is_client_suspended` reports the current state.

## Resync protocol

Use this when `sync` returns `full_resync_required = true`, or when the client
has no stored cursor (for example after a reinstall or a local database loss).

1. Call `get_snapshot_page(client, cursor, limit)` with `cursor = 0` and
   `limit = MAX_PAGE_SIZE`. Save the `latest_seq` from this first page as
   `snapshot_seq`.
2. Apply each entry. An entry is the latest change for one asset. Keep it only
   if its `seq` is higher than the `seq` already held for that asset.
3. Pass `next_cursor` back as `cursor` until `done` is true. The asset index is
   append-only, so pages never skip or repeat an asset, even if the admin
   publishes changes during the walk.
4. Call `sync(client, snapshot_seq, MAX_PAGE_SIZE)` repeatedly until
   `changes` is empty. Apply each change with the same higher-`seq` rule.
   Entries from step 3 can already include changes after `snapshot_seq`, so
   replaying them is safe.
5. Save the final `next_seq` as the cursor.

If step 4 returns `full_resync_required` again, the log moved past
`snapshot_seq` during the rebuild. Restart from step 1.

Snapshot entries come from a per-asset record that is kept after the change log
is pruned, so a snapshot is available even when the history is gone. Each
snapshot page counts as one request against the client's rate limit.

## Topic management

`subscribe` replaces the whole topic list. Two devices that share a client
address can overwrite each other's topics that way. Use these calls instead:

- `add_topics(client, topics)` adds topics and returns the full list. Topics
  already subscribed are ignored. The total is still capped at
  `MAX_SUBSCRIPTION_TOPICS`.
- `remove_topics(client, topics)` removes topics and returns the remaining
  list. Topics not subscribed are ignored. Removing the last topic deletes the
  subscription, as `unsubscribe` does. Requires an existing subscription
  (`NoSubscription` otherwise).

Each call changes only the topics it names, so a stale device cannot drop a
topic another device added.

## Pause

The admin can call `pause(admin)` to stop the contract during an incident. While
paused, every state-changing call and every read that returns change data
(`register_client`, `publish_change`, `subscribe`, `add_topics`,
`remove_topics`, `unsubscribe`, `sync`, `pull_notifications`,
`get_snapshot_page`) fails with `Paused`. `unpause(admin)` lifts it. Admin
settings (`set_rate_limit`) and view functions (`get_change`,
`get_latest_seq`, `get_client`, `get_subscription`, `is_paused`) still work.

## Payload size

`ChangeRecord` holds only `seq`, `kind`, `asset_id`, a 32-byte `payload_hash`,
and `ledger_ts`. The full record is fetched off-chain and verified against the
hash, so the on-chain response size does not depend on record size. Pages are
capped at `MAX_PAGE_SIZE` (100).

## Rate limiting

Each registered client has a sliding window (default 60 requests per 60 seconds),
set by the admin with `set_rate_limit` within the bounds
`1..=10_000` requests and `1..=86_400` seconds.
A change to these settings restarts every client's current window under the new
limit, so a tightened limit applies at once. Each client then gets the new budget
from a fresh window, and no client stays stuck over the new limit. The window is kept on a fixed
grid, and the previous grid window still counts toward the estimate in proportion to how much of it
overlaps the last `window_secs`, so a burst at the end of one window cannot be repeated at the start
of the next. `sync`, `pull_notifications`, `get_latest_seq`, `get_snapshot_page`, `subscribe`,
`add_topics` and `remove_topics` count against the window. Requests that fail validation (an
out-of-range `limit`, invalid topics, or a `pull_notifications` call without a subscription) are
rejected before they are charged. `unsubscribe` is not rate limited. Calls refused with `Paused` do
not count. Clients must authenticate, so the limit cannot be bypassed by changing arguments.

## Versioning policy

- `CURRENT_API_VERSION` is incremented when the response shape changes.
- `MIN_API_VERSION` is raised only after every client that depends on the old
  version has been updated.
- Clients should call `get_version_info` once per launch to check compatibility.

## Errors

See [error-reference.md](error-reference.md#mobileapi).
