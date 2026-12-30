use std::borrow::Cow;
/// Retry information for failed replicator pushes.
///
/// Tracks the number of retries and the next retry time using exponential
/// backoff intervals matching Go DefraDB's replicator retry behavior.
use std::time::Duration;
use std::{hash::Hash, hash::Hasher};
use web_time::{SystemTime, UNIX_EPOCH};

/// Go-compatible document retry ladder: 30s through a 32-minute cap.
///
/// Source parity: Go `cli/config/config.go`, default
/// `replicator.retryintervals`.
pub const RETRY_INTERVALS_SECS: &[u64] = &[30, 60, 120, 240, 480, 960, 1920];

/// Non-empty retry intervals in seconds. Attempts past the last rung repeat it.
#[derive(Debug, Clone)]
pub struct RetrySchedule {
    intervals: Cow<'static, [u64]>,
    longest: u64,
}

impl RetrySchedule {
    pub fn new(intervals: Vec<u64>) -> crate::Result<Self> {
        if intervals.is_empty() || intervals.contains(&0) {
            return Err(crate::Error::InvalidRetryIntervals);
        }
        Ok(Self::from_valid(Cow::Owned(intervals)))
    }

    fn from_valid(intervals: Cow<'static, [u64]>) -> Self {
        // Preserve the configured order and avoid rescanning it on every marker read.
        let longest = *intervals.iter().max().expect("non-empty retry schedule");
        Self { intervals, longest }
    }

    fn cap(&self, attempt: u32) -> u64 {
        self.intervals[(attempt as usize).min(self.intervals.len() - 1)]
    }
}

impl Default for RetrySchedule {
    fn default() -> Self {
        Self::from_valid(Cow::Borrowed(RETRY_INTERVALS_SECS))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RetryInfo {
    pub num_retries: u32,
    pub next_retry_unix: u64,
    /// Receiver backpressure deadline, preserved across reconnects and ladder changes.
    #[serde(default)]
    pub not_before_unix: u64,
    #[serde(default)]
    pub deferred_at_unix: u64,
    /// Durable round-robin start for the peer's presence-only scope markers:
    /// the scope the last bounded pass tried last.
    ///
    /// All scopes share this peer clock. Persisting the cursor prevents a
    /// bounded consumer from retrying the same failing lexical prefix after
    /// every sweep or process restart, and lets a pass read one page after it
    /// instead of the whole marker set.
    #[serde(default)]
    pub dispatch_after: Option<(RetryScope, String)>,
}

/// Durable sender obligations surfaced through P2P sync diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PushRetryMarkerStats {
    pub document_markers: usize,
    pub collection_markers: usize,
    pub scheduled_peers: usize,
    pub oldest_scheduled_retry_unix: Option<u64>,
}

/// What kind of push obligation a retry record represents.
///
/// Document heads replay by document id; collection commits replay by
/// collection id. Defaults to `Document` so legacy payload records decode for
/// one-way marker migration.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Default,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum RetryScope {
    #[default]
    Document,
    CollectionCommit,
}

/// Retry scope returned to the sender retry sweep, with its durable marker
/// generation used to reject stale acknowledgements.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PushRetryMarker {
    pub doc_id: String,
    pub collection_id: String,
    pub scope: RetryScope,
    pub retry_info: RetryInfo,
    /// Changes on every registration, even when the scope was already dirty.
    #[serde(default)]
    pub generation: u64,
}

impl PushRetryMarker {
    /// Whether this record is a doc-less collection-commit obligation.
    pub fn is_collection_commit(&self) -> bool {
        matches!(self.scope, RetryScope::CollectionCommit)
    }

    /// This scope's place in the peer's dispatch order.
    pub fn dispatch_key(&self) -> (RetryScope, String) {
        let id = if self.is_collection_commit() {
            &self.collection_id
        } else {
            &self.doc_id
        };
        (self.scope, id.clone())
    }
}

/// Pre-stage-3 payload record, decoded only while migrating old stores.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LegacyPersistedPushRetry {
    doc_id: String,
    collection_id: String,
    cid: String,
    priority: u64,
    #[serde(default = "default_pending")]
    pending: bool,
    #[serde(default)]
    scope: RetryScope,
    retry_info: RetryInfo,
}

/// Rewrite an embedded document ID in a legacy retry payload during the
/// document-short-ID migration. Marker records have empty values and return
/// `Ok(None)` without decoding.
pub fn rewrite_legacy_push_retry_doc_id(
    bytes: &[u8],
    old_doc_id: &str,
    canonical_doc_id: &str,
) -> crate::Result<Option<Vec<u8>>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let mut retry: LegacyPersistedPushRetry =
        defra_core::cbor::from_slice(bytes).map_err(|error| {
            crate::Error::retry_payload("failed to deserialize legacy push retry", error)
        })?;
    if retry.doc_id != old_doc_id {
        return Ok(None);
    }
    retry.doc_id = canonical_doc_id.to_string();
    defra_core::cbor::to_vec(&retry).map(Some).map_err(|error| {
        crate::Error::retry_payload("failed to serialize legacy push retry", error)
    })
}

fn default_pending() -> bool {
    true
}

impl RetryInfo {
    /// Create retry state that is due immediately.
    ///
    /// Fresh scope registration advances the peer clock to the first interval.
    pub fn new_initial() -> Self {
        Self {
            num_retries: 0,
            next_retry_unix: 0,
            not_before_unix: 0,
            deferred_at_unix: 0,
            dispatch_after: None,
        }
    }

    /// Returns true if a retry is due (current time >= next_retry_unix).
    pub fn is_due(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        now >= self.next_retry_unix.max(self.not_before_unix)
    }

    pub fn is_backpressure_elapsed(&self) -> bool {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            >= self.not_before_unix
    }

    /// Bump the retry counter and schedule the next retry with exponential backoff.
    pub fn bump(&mut self) {
        self.bump_for("");
    }

    /// Advance with deterministic bounded jitter derived from the peer and
    /// retry rung.  The published Go-compatible ladder remains the cap while
    /// peers do not wake in lockstep after a fleet-wide outage.
    pub fn bump_for(&mut self, retry_key: &str) {
        self.bump_with_schedule(retry_key, &RetrySchedule::default());
    }

    /// Advance using the configured ladder, preserving peer-scoped jitter.
    pub fn bump_with_schedule(&mut self, retry_key: &str, schedule: &RetrySchedule) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let cap = schedule.cap(self.num_retries);
        let floor = (cap / 2).max(1);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        retry_key.hash(&mut hasher);
        self.num_retries.hash(&mut hasher);
        let delay = floor + hasher.finish() % (cap - floor + 1);
        self.next_retry_unix = now.saturating_add(delay).max(self.not_before_unix);
        self.num_retries = self.num_retries.saturating_add(1);
    }

    /// Return to the first rung after the peer took a delivery, which refutes
    /// the escalation its failures charged. A rung or deadline that is already
    /// lower is kept, so a due peer stays due. Returns whether either moved.
    pub fn restart_after_delivery(&mut self, retry_key: &str, schedule: &RetrySchedule) -> bool {
        let mut first = Self {
            num_retries: 0,
            ..self.clone()
        };
        first.bump_with_schedule(retry_key, schedule);
        let restarted =
            first.num_retries < self.num_retries || first.next_retry_unix < self.next_retry_unix;
        self.num_retries = self.num_retries.min(first.num_retries);
        self.next_retry_unix = self.next_retry_unix.min(first.next_retry_unix);
        restarted
    }

    /// No rung of `schedule` waits longer than its longest one, so a deadline
    /// further ahead was written before the wall clock stepped back, or under
    /// a longer ladder, and is due now. Receiver backpressure still holds.
    pub fn bounded_by(self, schedule: &RetrySchedule) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.bounded_at(schedule, now)
    }

    fn bounded_at(mut self, schedule: &RetrySchedule, now: u64) -> Self {
        let bound = now.saturating_add(schedule.longest);
        if self.next_retry_unix > bound.max(self.not_before_unix) {
            self.next_retry_unix = now.max(self.not_before_unix);
        }
        self
    }

    /// Schedule another attempt without recording a delivery failure.
    pub fn defer_for(&mut self, delay: Duration) {
        let (_, deadline) = Self::deferred_deadline(delay);
        self.next_retry_unix = deadline.max(self.not_before_unix);
    }

    /// Preserve receiver-requested backpressure across other schedule changes.
    pub fn defer_for_hint(&mut self, delay: Duration) {
        let (now, deadline) = Self::deferred_deadline(delay);
        if !delay.is_zero() && deadline > self.not_before_unix {
            self.not_before_unix = deadline;
            self.deferred_at_unix = now;
        }
        self.next_retry_unix = deadline.max(self.not_before_unix);
    }

    fn deferred_deadline(delay: Duration) -> (u64, u64) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        if delay.is_zero() {
            return (now.as_secs(), now.as_secs());
        }
        let deadline = now.saturating_add(delay);
        // The durable clock has second precision: round up, never retry early.
        (
            now.as_secs(),
            deadline
                .as_secs()
                .saturating_add(u64::from(deadline.subsec_nanos() > 0)),
        )
    }

    pub fn to_bytes(&self) -> crate::Result<Vec<u8>> {
        defra_core::cbor::to_vec(self)
            .map_err(|e| crate::Error::retry_payload("failed to serialize RetryInfo", e))
    }

    pub fn from_bytes(bytes: &[u8]) -> crate::Result<Self> {
        let mut info: Self = defra_core::cbor::from_slice(bytes)
            .map_err(|e| crate::Error::retry_payload("failed to deserialize RetryInfo", e))?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // A clock rollback cannot turn a short receiver hint into an hour-long pause.
        if now < info.deferred_at_unix {
            info.next_retry_unix =
                now.saturating_add(info.next_retry_unix.saturating_sub(info.not_before_unix));
            info.not_before_unix = 0;
            info.deferred_at_unix = 0;
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize)]
    struct LegacyRetryInfo {
        num_retries: u32,
        next_retry_unix: u64,
    }

    #[test]
    fn test_new_initial_is_due() {
        let info = RetryInfo::new_initial();
        assert!(info.is_due());
        assert_eq!(info.num_retries, 0);
    }

    #[test]
    fn retry_after_rounds_up_and_survives_activation_and_restart() {
        let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut info = RetryInfo::new_initial();
        info.defer_for_hint(Duration::from_millis(1500));
        assert!(Duration::from_secs(info.next_retry_unix) >= before + Duration::from_millis(1500));
        let deadline = info.not_before_unix;
        info.defer_for(Duration::ZERO);
        assert_eq!(info.next_retry_unix, deadline);
        info.defer_for(Duration::from_millis(1));
        assert_eq!(info.next_retry_unix, deadline);
        let restarted = RetryInfo::from_bytes(&info.to_bytes().unwrap()).unwrap();
        assert_eq!(restarted.not_before_unix, deadline);
        assert!(!restarted.is_backpressure_elapsed());
    }

    #[test]
    fn legacy_retry_info_decodes_without_a_dispatch_cursor() {
        let bytes = defra_core::cbor::to_vec(&LegacyRetryInfo {
            num_retries: 4,
            next_retry_unix: 42,
        })
        .unwrap();
        let decoded = RetryInfo::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.num_retries, 4);
        assert_eq!(decoded.next_retry_unix, 42);
        assert_eq!(decoded.dispatch_after, None);
    }

    #[test]
    fn counted_dispatch_cursor_decodes_without_a_dispatch_cursor() {
        #[derive(serde::Serialize)]
        struct CountedCursorRetryInfo {
            num_retries: u32,
            next_retry_unix: u64,
            dispatch_cursor: u64,
        }
        let bytes = defra_core::cbor::to_vec(&CountedCursorRetryInfo {
            num_retries: 4,
            next_retry_unix: 42,
            dispatch_cursor: 17,
        })
        .unwrap();
        let decoded = RetryInfo::from_bytes(&bytes).unwrap();
        assert_eq!(decoded.num_retries, 4);
        assert_eq!(decoded.dispatch_after, None);
    }

    #[test]
    fn test_bump_advances_retry() {
        let mut info = RetryInfo::new_initial();
        info.bump();
        assert_eq!(info.num_retries, 1);
        assert!(!info.is_due());
    }

    #[test]
    #[mantra_macros::req_test("defra.net.replicator.schedule_horizon")]
    fn a_valid_earlier_retry_survives_a_short_final_rung() {
        let now = 1_000;
        for (intervals, last) in [(vec![120, 5], 5), (vec![5, 120], 120)] {
            let schedule = RetrySchedule::new(intervals).unwrap();
            let reload = |delay, hint| {
                let mut info = RetryInfo::new_initial();
                info.num_retries = 1;
                info.next_retry_unix = now + delay;
                info.not_before_unix = hint;
                let bytes = info.to_bytes().unwrap();
                RetryInfo::from_bytes(&bytes)
                    .unwrap()
                    .bounded_at(&schedule, now)
                    .next_retry_unix
            };
            for delay in [60, 93, 120] {
                assert_eq!(reload(delay, 0), now + delay);
            }
            assert_eq!(reload(121, 0), now);
            assert_eq!(reload(170, now + 150), now + 150);
            assert_eq!(schedule.cap(u32::MAX), last);
        }
    }

    #[test]
    fn test_retry_intervals_match_go_document_ladder() {
        assert_eq!(RETRY_INTERVALS_SECS, &[30, 60, 120, 240, 480, 960, 1920]);
    }

    #[test]
    fn test_roundtrip() {
        let info = RetryInfo::new_initial();
        let bytes = info.to_bytes().unwrap();
        let restored = RetryInfo::from_bytes(&bytes).unwrap();
        assert_eq!(restored.num_retries, info.num_retries);
        assert_eq!(restored.next_retry_unix, info.next_retry_unix);
    }

    #[test]
    fn persisted_retry_without_pending_field_defaults_to_pending() {
        #[derive(serde::Serialize)]
        struct LegacyRetryFixture<'a> {
            doc_id: &'a str,
            collection_id: &'a str,
            cid: &'a str,
            priority: u64,
            retry_info: RetryInfo,
        }

        let bytes = defra_core::cbor::to_vec(&LegacyRetryFixture {
            doc_id: "doc",
            collection_id: "collection",
            cid: "cid",
            priority: 1,
            retry_info: RetryInfo::new_initial(),
        })
        .unwrap();
        let rewritten = rewrite_legacy_push_retry_doc_id(&bytes, "doc", "canonical")
            .unwrap()
            .unwrap();
        let restored: LegacyPersistedPushRetry = defra_core::cbor::from_slice(&rewritten).unwrap();

        assert!(restored.pending);
        assert_eq!(restored.doc_id, "canonical");
    }
    #[test]
    fn malformed_retry_payload_keeps_context_and_the_typed_core_cause() {
        let error = RetryInfo::from_bytes(&[0xff]).unwrap_err();
        assert!(error
            .to_string()
            .starts_with("failed to deserialize RetryInfo: "));
        assert_eq!(error, error.clone());
        let crate::Error::RetryPayload { context, source } = error else {
            panic!("retry payload decoding keeps its typed core cause")
        };
        assert_eq!(context, "failed to deserialize RetryInfo");
        assert!(matches!(source.cause(), defra_core::Error::Cbor(_)));
    }
}
