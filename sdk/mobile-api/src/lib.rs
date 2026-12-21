//! Backend helpers for mobile clients (#1745).
//!
//! The Mainstay repo has no HTTP server. These helpers hold the logic a mobile
//! API needs, and they have no dependencies and no transport:
//!
//! - **API versioning**: negotiate a client's requested major version.
//! - **Rate limiting**: per-client token bucket for mobile traffic.
//! - **Offline-first sync**: a change log with cursor-based delta pages, and
//!   compaction so a client that was offline gets only the latest state per entity.
//! - **Push notifications**: a bounded per-device queue with de-duplication and ack.
//! - **Payload minimization**: field projection so clients ask only for the fields they render.
//!
//! Wire these into an HTTP server (for example the one described in
//! `terraform/modules/api-server`) to serve mobile clients.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Errors returned by the mobile API helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MobileApiError {
    /// The version string is not of the form `v<major>` or `<major>`.
    InvalidVersion(String),
    /// The requested major version is not supported by this server.
    UnsupportedVersion { requested: u32, supported: Vec<u32> },
    /// The client has exhausted its request budget. Retry after the given seconds.
    RateLimited { retry_after_secs: u64 },
    /// The field list ends in an escape character with nothing to escape.
    MalformedFields(String),
    /// The limiter already tracks `max_clients` clients and none is idle enough to evict.
    ClientLimitReached { max_clients: usize },
    /// The device's push queue already holds `max_per_device` notifications. The new one was not queued.
    QueueFull {
        device: String,
        max_per_device: usize,
    },
    /// A notification with this ID is already queued for the device.
    DuplicateNotification { id: u64 },
}

/// Parse `v2` or `2` into a major version number.
pub fn parse_version(raw: &str) -> Result<u32, MobileApiError> {
    raw.strip_prefix('v')
        .unwrap_or(raw)
        .parse::<u32>()
        .map_err(|_| MobileApiError::InvalidVersion(raw.to_string()))
}

/// Resolve a client's requested API version against the server's supported majors.
///
/// Returns the requested major if it is supported, or an error that lists what is.
pub fn negotiate_version(requested: &str, supported: &[u32]) -> Result<u32, MobileApiError> {
    let major = parse_version(requested)?;
    if supported.contains(&major) {
        Ok(major)
    } else {
        Err(MobileApiError::UnsupportedVersion {
            requested: major,
            supported: supported.to_vec(),
        })
    }
}

/// Default cap on the number of clients a [`RateLimiter`] tracks at once.
pub const DEFAULT_MAX_CLIENTS: usize = 10_000;

/// Token-bucket rate limiter keyed by client ID.
///
/// Time is passed in explicitly (seconds) so the limiter is deterministic and easy
/// to test. Token math uses milli-tokens to avoid floating point.
///
/// Memory is bounded: a bucket that has been idle for a full refill period is back
/// at capacity, so it is evicted without changing any client's allowance. New
/// clients are refused with [`MobileApiError::ClientLimitReached`] when
/// `max_clients` buckets are tracked and none of them is idle enough to evict.
#[derive(Debug)]
pub struct RateLimiter {
    capacity_milli: u64,
    refill_milli_per_sec: u64,
    max_clients: usize,
    buckets: HashMap<String, Bucket>,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens_milli: u64,
    last_secs: u64,
}

impl RateLimiter {
    /// Create a limiter that allows bursts of `capacity` requests and refills at
    /// `refill_per_sec` requests per second.
    ///
    /// # Panics
    /// Panics if `capacity` or `refill_per_sec` is zero.
    pub fn new(capacity: u32, refill_per_sec: u32) -> Self {
        assert!(capacity > 0, "capacity must be > 0");
        assert!(refill_per_sec > 0, "refill_per_sec must be > 0");
        Self {
            capacity_milli: capacity as u64 * 1000,
            refill_milli_per_sec: refill_per_sec as u64 * 1000,
            max_clients: DEFAULT_MAX_CLIENTS,
            buckets: HashMap::new(),
        }
    }

    /// Set the maximum number of clients tracked at once.
    ///
    /// # Panics
    /// Panics if `max_clients` is zero.
    pub fn with_max_clients(mut self, max_clients: usize) -> Self {
        assert!(max_clients > 0, "max_clients must be > 0");
        self.max_clients = max_clients;
        self
    }

    /// Number of clients currently tracked.
    pub fn tracked_clients(&self) -> usize {
        self.buckets.len()
    }

    /// Seconds a bucket must sit idle to be back at full capacity.
    fn idle_period_secs(&self) -> u64 {
        self.capacity_milli.div_ceil(self.refill_milli_per_sec)
    }

    /// Drop every bucket that has been idle for at least a full refill period.
    fn evict_idle(&mut self, now_secs: u64) {
        let idle = self.idle_period_secs();
        self.buckets
            .retain(|_, b| now_secs.saturating_sub(b.last_secs) < idle);
    }

    /// Consume one request token for `client` at time `now_secs`.
    ///
    /// # Errors
    /// Returns [`MobileApiError::RateLimited`] with the seconds until the next token if the bucket is empty.
    /// Returns [`MobileApiError::ClientLimitReached`] if `client` is new and the limiter is full.
    pub fn check(&mut self, client: &str, now_secs: u64) -> Result<(), MobileApiError> {
        if !self.buckets.contains_key(client) {
            self.evict_idle(now_secs);
            if self.buckets.len() >= self.max_clients {
                return Err(MobileApiError::ClientLimitReached {
                    max_clients: self.max_clients,
                });
            }
        }

        let cap = self.capacity_milli;
        let refill = self.refill_milli_per_sec;
        let bucket = self.buckets.entry(client.to_string()).or_insert(Bucket {
            tokens_milli: cap,
            last_secs: now_secs,
        });

        let elapsed = now_secs.saturating_sub(bucket.last_secs);
        bucket.tokens_milli = cap.min(
            bucket
                .tokens_milli
                .saturating_add(elapsed.saturating_mul(refill)),
        );
        bucket.last_secs = now_secs;

        if bucket.tokens_milli >= 1000 {
            bucket.tokens_milli -= 1000;
            Ok(())
        } else {
            let missing = 1000 - bucket.tokens_milli;
            Err(MobileApiError::RateLimited {
                retry_after_secs: missing.div_ceil(refill),
            })
        }
    }
}

/// One change to an entity, ordered by `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub seq: u64,
    pub entity_id: u64,
    /// `true` if the entity was removed. `payload` is empty in that case.
    pub deleted: bool,
    pub payload: String,
}

/// One page of changes returned to a syncing client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPage {
    pub changes: Vec<Change>,
    /// Pass this back as `since` on the next request. Equals `since` when nothing new.
    pub next_cursor: u64,
    pub has_more: bool,
}

/// Append-only change log that backs delta sync.
#[derive(Debug, Default)]
pub struct ChangeLog {
    next_seq: u64,
    changes: Vec<Change>,
}

impl ChangeLog {
    /// Record an upsert (`Some(payload)`) or a delete (`None`). Returns the new sequence number.
    pub fn record(&mut self, entity_id: u64, payload: Option<String>) -> u64 {
        self.next_seq += 1;
        self.changes.push(Change {
            seq: self.next_seq,
            entity_id,
            deleted: payload.is_none(),
            payload: payload.unwrap_or_default(),
        });
        self.next_seq
    }

    /// Return up to `limit` changes with `seq > since`, in order.
    pub fn delta(&self, since: u64, limit: usize) -> SyncPage {
        let start = self.changes.partition_point(|c| c.seq <= since);
        let end = (start + limit).min(self.changes.len());
        let changes = self.changes[start..end].to_vec();
        let next_cursor = changes.last().map_or(since, |c| c.seq);
        SyncPage {
            changes,
            next_cursor,
            has_more: end < self.changes.len(),
        }
    }
}

/// Keep only the latest change per entity, in sequence order.
///
/// A client that has been offline for a while only needs the final state of each
/// entity, not every intermediate edit. Compacting cuts the payload size.
pub fn compact(changes: &[Change]) -> Vec<Change> {
    let mut latest: BTreeMap<u64, &Change> = BTreeMap::new();
    for change in changes {
        latest.insert(change.entity_id, change);
    }
    let mut out: Vec<Change> = latest.into_values().cloned().collect();
    out.sort_by_key(|c| c.seq);
    out
}

/// A push notification addressed to one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushNotification {
    pub id: u64,
    pub kind: String,
    pub body: String,
}

/// Result of [`PushQueue::ack`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AckReport {
    /// Number of notifications removed from the queue.
    pub removed: usize,
    /// Requested IDs that were not queued for the device, in request order.
    /// Includes IDs that were already acknowledged.
    pub unknown: Vec<u64>,
}

/// Per-device push queue. Bounded: when a device's queue is full, `enqueue` returns
/// [`MobileApiError::QueueFull`] and the new notification is not queued. Each such
/// rejection is counted, see [`PushQueue::dropped_count`].
#[derive(Debug)]
pub struct PushQueue {
    max_per_device: usize,
    dropped: u64,
    queues: HashMap<String, VecDeque<PushNotification>>,
}

impl PushQueue {
    /// # Panics
    /// Panics if `max_per_device` is zero.
    pub fn new(max_per_device: usize) -> Self {
        assert!(max_per_device > 0, "max_per_device must be > 0");
        Self {
            max_per_device,
            dropped: 0,
            queues: HashMap::new(),
        }
    }

    /// Queue a notification for `device`.
    ///
    /// # Errors
    /// - [`MobileApiError::DuplicateNotification`] if a notification with the same ID is already queued.
    /// - [`MobileApiError::QueueFull`] if the device's queue is at capacity. The notification is not queued
    ///   and [`PushQueue::dropped_count`] is incremented.
    pub fn enqueue(
        &mut self,
        device: &str,
        notification: PushNotification,
    ) -> Result<(), MobileApiError> {
        let queue = self.queues.entry(device.to_string()).or_default();
        if queue.iter().any(|n| n.id == notification.id) {
            return Err(MobileApiError::DuplicateNotification {
                id: notification.id,
            });
        }
        if queue.len() >= self.max_per_device {
            self.dropped += 1;
            return Err(MobileApiError::QueueFull {
                device: device.to_string(),
                max_per_device: self.max_per_device,
            });
        }
        queue.push_back(notification);
        Ok(())
    }

    /// Total number of notifications rejected because a device queue was full.
    pub fn dropped_count(&self) -> u64 {
        self.dropped
    }

    /// Up to `limit` notifications still waiting for `device`, oldest first.
    ///
    /// The limit bounds the response size for devices with a long backlog. Acknowledge
    /// the delivered IDs and call again to fetch the next page.
    pub fn pending(&self, device: &str, limit: usize) -> Vec<PushNotification> {
        self.queues
            .get(device)
            .map(|q| q.iter().take(limit).cloned().collect())
            .unwrap_or_default()
    }

    /// Acknowledge delivered notifications.
    ///
    /// Returns an [`AckReport`] with how many were removed and which requested IDs were
    /// not queued for `device`. An ID that was already acknowledged is reported as unknown.
    pub fn ack(&mut self, device: &str, ids: &[u64]) -> AckReport {
        let requested: HashSet<u64> = ids.iter().copied().collect();
        let Some(queue) = self.queues.get_mut(device) else {
            return AckReport {
                removed: 0,
                unknown: ids.to_vec(),
            };
        };
        let queued: HashSet<u64> = queue.iter().map(|n| n.id).collect();
        let unknown = ids
            .iter()
            .copied()
            .filter(|id| !queued.contains(id))
            .collect();
        let before = queue.len();
        queue.retain(|n| !requested.contains(&n.id));
        AckReport {
            removed: before - queue.len(),
            unknown,
        }
    }
}

/// Split a comma-separated field list such as `"id,status"` into field names.
///
/// Escaping rules:
///
/// - `,` separates fields.
/// - `\` escapes the next character, so `\,` puts a literal comma inside a name
///   and `\\` puts a literal backslash in one.
/// - Whitespace around each name is trimmed, and blank names are dropped.
/// - A backslash at the very end of the input has nothing to escape and is
///   rejected with [`MobileApiError::MalformedFields`].
///
/// Without escaping, a name that contained a comma would split silently and shift
/// every later field.
pub fn parse_fields(raw: &str) -> Result<Vec<String>, MobileApiError> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = raw.chars();

    while let Some(c) = chars.next() {
        match c {
            ',' => push_field(&mut fields, &mut current),
            '\\' => match chars.next() {
                Some(escaped) => current.push(escaped),
                None => return Err(MobileApiError::MalformedFields(raw.to_string())),
            },
            other => current.push(other),
        }
    }
    push_field(&mut fields, &mut current);
    Ok(fields)
}

fn push_field(fields: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        fields.push(trimmed.to_string());
    }
    current.clear();
}

/// Return only the requested fields of a record. An empty `fields` list returns the whole record.
/// Unknown field names are ignored.
pub fn select_fields(
    record: &BTreeMap<String, String>,
    fields: &[&str],
) -> BTreeMap<String, String> {
    if fields.is_empty() {
        return record.clone();
    }
    fields
        .iter()
        .filter_map(|f| record.get(*f).map(|v| (f.to_string(), v.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> BTreeMap<String, String> {
        [("id", "7"), ("status", "Active"), ("notes", "long text")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn version_parses_with_or_without_prefix() {
        assert_eq!(parse_version("v2"), Ok(2));
        assert_eq!(parse_version("3"), Ok(3));
        assert!(matches!(
            parse_version("vx"),
            Err(MobileApiError::InvalidVersion(_))
        ));
    }

    #[test]
    fn negotiation_accepts_supported_and_lists_supported_on_failure() {
        assert_eq!(negotiate_version("v1", &[1, 2]), Ok(1));
        assert_eq!(
            negotiate_version("v9", &[1, 2]),
            Err(MobileApiError::UnsupportedVersion {
                requested: 9,
                supported: vec![1, 2]
            })
        );
    }

    #[test]
    fn rate_limiter_allows_burst_then_limits() {
        let mut rl = RateLimiter::new(2, 1);
        assert!(rl.check("app", 100).is_ok());
        assert!(rl.check("app", 100).is_ok());
        assert_eq!(
            rl.check("app", 100),
            Err(MobileApiError::RateLimited {
                retry_after_secs: 1
            })
        );
    }

    #[test]
    fn rate_limiter_refills_over_time_and_isolates_clients() {
        let mut rl = RateLimiter::new(1, 1);
        assert!(rl.check("a", 0).is_ok());
        assert!(rl.check("a", 0).is_err());
        assert!(rl.check("a", 1).is_ok());
        // Another client is unaffected
        assert!(rl.check("b", 1).is_ok());
    }

    #[test]
    fn rate_limiter_evicts_buckets_idle_for_a_full_refill_period() {
        // Capacity 2 at 1/s: a bucket is full again after 2 idle seconds.
        let mut rl = RateLimiter::new(2, 1);
        assert!(rl.check("a", 0).is_ok());
        assert_eq!(rl.tracked_clients(), 1);

        // Inserting a new client at t=1 keeps "a" (only 1s idle).
        assert!(rl.check("b", 1).is_ok());
        assert_eq!(rl.tracked_clients(), 2);

        // At t=2 "a" has been idle for 2s and is evicted; "b" is still fresh.
        assert!(rl.check("c", 2).is_ok());
        assert_eq!(rl.tracked_clients(), 2);
    }

    #[test]
    fn rate_limiter_eviction_does_not_change_allowance() {
        let mut rl = RateLimiter::new(2, 1);
        assert!(rl.check("a", 0).is_ok());
        assert!(rl.check("a", 0).is_ok());
        assert!(rl.check("a", 0).is_err());
        // Let "a" go idle long enough to be evicted, then come back: it gets a full burst.
        assert!(rl.check("b", 2).is_ok());
        assert!(rl.check("a", 2).is_ok());
        assert!(rl.check("a", 2).is_ok());
        assert!(rl.check("a", 2).is_err());
    }

    #[test]
    fn rate_limiter_rejects_new_clients_when_full_of_active_buckets() {
        let mut rl = RateLimiter::new(5, 1).with_max_clients(2);
        assert!(rl.check("a", 0).is_ok());
        assert!(rl.check("b", 0).is_ok());
        assert_eq!(
            rl.check("c", 0),
            Err(MobileApiError::ClientLimitReached { max_clients: 2 })
        );
        // Existing clients are still served at the cap.
        assert!(rl.check("a", 0).is_ok());
        assert_eq!(rl.tracked_clients(), 2);
    }

    #[test]
    fn rate_limiter_admits_new_client_once_an_idle_bucket_is_evicted() {
        let mut rl = RateLimiter::new(5, 1).with_max_clients(2);
        assert!(rl.check("a", 0).is_ok());
        assert!(rl.check("b", 0).is_ok());
        assert!(rl.check("c", 0).is_err());
        // "a" and "b" have been idle for the 5s refill period, so room opens up.
        assert!(rl.check("c", 5).is_ok());
        assert_eq!(rl.tracked_clients(), 1);
    }

    #[test]
    #[should_panic(expected = "max_clients must be > 0")]
    fn rate_limiter_rejects_zero_client_cap() {
        let _ = RateLimiter::new(1, 1).with_max_clients(0);
    }

    #[test]
    fn delta_returns_pages_with_cursor() {
        let mut log = ChangeLog::default();
        for id in 1..=5 {
            log.record(id, Some(format!("v{id}")));
        }
        let first = log.delta(0, 2);
        assert_eq!(first.changes.len(), 2);
        assert!(first.has_more);
        assert_eq!(first.next_cursor, 2);

        let second = log.delta(first.next_cursor, 10);
        assert_eq!(
            second.changes.iter().map(|c| c.seq).collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        assert!(!second.has_more);

        let caught_up = log.delta(5, 10);
        assert!(caught_up.changes.is_empty());
        assert_eq!(caught_up.next_cursor, 5);
    }

    #[test]
    fn deletes_are_recorded_as_tombstones() {
        let mut log = ChangeLog::default();
        log.record(9, None);
        let page = log.delta(0, 10);
        assert!(page.changes[0].deleted);
        assert!(page.changes[0].payload.is_empty());
    }

    #[test]
    fn compact_keeps_latest_per_entity_in_order() {
        let mut log = ChangeLog::default();
        log.record(1, Some("a".into()));
        log.record(2, Some("b".into()));
        log.record(1, Some("a2".into()));
        log.record(2, None);
        let page = log.delta(0, 100);
        let compacted = compact(&page.changes);
        assert_eq!(compacted.len(), 2);
        assert_eq!(compacted[0].entity_id, 1);
        assert_eq!(compacted[0].payload, "a2");
        assert!(compacted[1].deleted);
    }

    #[test]
    fn push_queue_dedupes_bounds_and_acks() {
        let mut q = PushQueue::new(2);
        let n = |id| PushNotification {
            id,
            kind: "alert".into(),
            body: format!("n{id}"),
        };
        assert!(q.enqueue("dev", n(1)).is_ok());
        assert_eq!(
            q.enqueue("dev", n(1)),
            Err(MobileApiError::DuplicateNotification { id: 1 })
        );
        assert!(q.enqueue("dev", n(2)).is_ok());
        assert_eq!(
            q.enqueue("dev", n(3)),
            Err(MobileApiError::QueueFull {
                device: "dev".into(),
                max_per_device: 2
            }),
            "new notification rejected when full"
        );
        let ids: Vec<u64> = q.pending("dev", 10).iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![1, 2]);
        assert_eq!(q.ack("dev", &[2]).removed, 1);
        assert_eq!(q.pending("dev", 10).len(), 1);
        assert_eq!(q.ack("unknown", &[1]).removed, 0);
    }

    #[test]
    fn push_queue_ack_reports_unknown_ids() {
        let mut q = PushQueue::new(5);
        let n = |id| PushNotification {
            id,
            kind: "alert".into(),
            body: String::new(),
        };
        q.enqueue("dev", n(1)).unwrap();
        q.enqueue("dev", n(2)).unwrap();

        // A typo (99) and an ID never queued are reported; the real ID is removed.
        let report = q.ack("dev", &[1, 99]);
        assert_eq!(report.removed, 1);
        assert_eq!(report.unknown, vec![99]);

        // Acknowledging an already-acked ID removes nothing and reports it as unknown.
        let again = q.ack("dev", &[1, 2]);
        assert_eq!(again.removed, 1);
        assert_eq!(again.unknown, vec![1]);

        // A device with no queue reports every requested ID as unknown.
        let none = q.ack("nobody", &[7, 8]);
        assert_eq!(
            none,
            AckReport {
                removed: 0,
                unknown: vec![7, 8]
            }
        );
    }

    #[test]
    fn push_queue_pending_pages_through_a_large_backlog() {
        let mut q = PushQueue::new(250);
        for id in 1..=120 {
            q.enqueue(
                "dev",
                PushNotification {
                    id,
                    kind: "alert".into(),
                    body: String::new(),
                },
            )
            .unwrap();
        }
        // A page is capped at the requested limit, oldest first.
        let first: Vec<u64> = q.pending("dev", 50).iter().map(|n| n.id).collect();
        assert_eq!(first.len(), 50);
        assert_eq!(first.first(), Some(&1));
        assert_eq!(first.last(), Some(&50));

        // Acknowledging a page lets the next call return the following page.
        q.ack("dev", &first);
        let second: Vec<u64> = q.pending("dev", 50).iter().map(|n| n.id).collect();
        assert_eq!(second.first(), Some(&51));
        assert_eq!(second.len(), 50);

        // A limit larger than the backlog returns everything; zero returns nothing.
        assert_eq!(q.pending("dev", 1_000).len(), 70);
        assert!(q.pending("dev", 0).is_empty());
        assert!(q.pending("unknown", 10).is_empty());
    }

    #[test]
    fn push_queue_counts_notifications_rejected_when_full() {
        let mut q = PushQueue::new(1);
        let n = |id| PushNotification {
            id,
            kind: "alert".into(),
            body: String::new(),
        };
        assert_eq!(q.dropped_count(), 0);
        assert!(q.enqueue("dev", n(1)).is_ok());
        assert!(q.enqueue("dev", n(2)).is_err());
        assert!(q.enqueue("dev", n(3)).is_err());
        assert_eq!(q.dropped_count(), 2);
        // Duplicates are not drops.
        assert!(q.enqueue("dev", n(1)).is_err());
        assert_eq!(q.dropped_count(), 2);
        // Other devices have their own capacity.
        assert!(q.enqueue("other", n(2)).is_ok());
        assert_eq!(q.dropped_count(), 2);
    }

    #[test]
    fn projection_returns_requested_fields_only() {
        let rec = record();
        let fields = parse_fields("id, status ,,missing").unwrap();
        let names: Vec<&str> = fields.iter().map(String::as_str).collect();
        let selected = select_fields(&rec, &names);
        assert_eq!(selected.len(), 2);
        assert_eq!(selected.get("status").map(String::as_str), Some("Active"));
        assert!(!selected.contains_key("notes"));
        assert_eq!(select_fields(&rec, &[]), rec);
    }

    #[test]
    fn escaped_delimiter_stays_inside_its_field() {
        assert_eq!(
            parse_fields(r"a\,b,c").unwrap(),
            vec!["a,b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn delimiter_inside_value_does_not_shift_later_fields() {
        let fields = parse_fields(r"x\,y,status,id").unwrap();
        assert_eq!(fields, vec!["x,y", "status", "id"]);
    }

    #[test]
    fn escaped_backslash_is_literal_and_does_not_escape_the_next_comma() {
        assert_eq!(
            parse_fields(r"a\\,b").unwrap(),
            vec!["a\\".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn trailing_backslash_is_rejected() {
        assert!(matches!(
            parse_fields(r"id,status\"),
            Err(MobileApiError::MalformedFields(_))
        ));
    }

    #[test]
    fn empty_and_blank_input_yields_no_fields() {
        assert!(parse_fields("").unwrap().is_empty());
        assert!(parse_fields(" , ,").unwrap().is_empty());
    }
}
