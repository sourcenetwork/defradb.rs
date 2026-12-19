//! Replicator types for persistent peer replication configuration.
//!
//! A replicator is a peer that is authorized to replicate specific collections.
//! This module defines the types used to persist and manage replicator state.
//!
//! # Wire format parity with Go
//!
//! Go DefraDB persists `client.Replicator` with `encoding/json` (see
//! `defradb/internal/db/p2p/replicator.go:149,508,525`), using the field
//! names `ID`, `Addresses`, `CollectionIDs`, `Status`, `LastStatusChange`.
//! Rust must match byte-for-byte so a shared peerstore (or future migration
//! path) can round-trip between implementations.

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use thiserror::Error;

/// Error type for replicator operations.
#[derive(Debug, Clone, Error)]
#[non_exhaustive]
pub enum ReplicatorError {
    /// The peer ID string is invalid.
    #[error("invalid peer ID: {0}")]
    InvalidPeerId(String),
    /// No collections specified.
    #[error("collections cannot be empty")]
    EmptyCollections,
    /// Unknown `ReplicatorStatus` byte on decode.
    #[error("unknown ReplicatorStatus byte: {0}")]
    InvalidStatus(u8),
}

/// Status of a replicator, mirroring Go's `client.ReplicatorStatus`.
///
/// Go defines it as `uint8` with `Active = 0`, `Inactive = 1`
/// (`defradb/client/replicator.go:27-34`). Rust serializes as the same
/// integer so JSON round-trips byte-for-byte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
#[serde(into = "u8", try_from = "u8")]
pub enum ReplicatorStatus {
    #[default]
    Active = 0,
    Inactive = 1,
}

/// Per-collection filter for filtered replication.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplicationFilter {
    /// A DefraDB query-filter conditions map, e.g. `{"agent_did": {"_eq": "did:a"}}`.
    Predicate(serde_json::Map<String, JsonValue>),
    /// Deferred ACP-based filter (not evaluated in p2p; reserved for future use).
    Acp { relation: String },
}

impl Eq for ReplicationFilter {}

/// Tagged serde representation for new-format filters.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReplicationFilterTagged {
    Predicate(serde_json::Map<String, JsonValue>),
    Acp { relation: String },
}

/// Legacy wire shape: `{"Field": "...", "Value": ...}`.
#[derive(Deserialize)]
struct LegacyFilter {
    #[serde(rename = "Field")]
    field: String,
    #[serde(rename = "Value")]
    value: JsonValue,
}

impl From<&ReplicationFilter> for ReplicationFilterTagged {
    fn from(f: &ReplicationFilter) -> Self {
        match f {
            ReplicationFilter::Predicate(m) => ReplicationFilterTagged::Predicate(m.clone()),
            ReplicationFilter::Acp { relation } => ReplicationFilterTagged::Acp {
                relation: relation.clone(),
            },
        }
    }
}

impl Serialize for ReplicationFilter {
    fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        ReplicationFilterTagged::from(self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for ReplicationFilter {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let v = JsonValue::deserialize(d)?;
        if v.as_object()
            .map(|o| o.contains_key("Field"))
            .unwrap_or(false)
        {
            let legacy: LegacyFilter =
                serde_json::from_value(v).map_err(serde::de::Error::custom)?;
            Ok(ReplicationFilter::eq(legacy.field, legacy.value))
        } else {
            let tagged: ReplicationFilterTagged =
                serde_json::from_value(v).map_err(serde::de::Error::custom)?;
            Ok(match tagged {
                ReplicationFilterTagged::Predicate(m) => ReplicationFilter::Predicate(m),
                ReplicationFilterTagged::Acp { relation } => ReplicationFilter::Acp { relation },
            })
        }
    }
}

impl ReplicationFilter {
    /// Create a legacy-compatible equality filter. Normalizes to `Predicate({field: {_eq: value}})`.
    pub fn new(field: impl Into<String>, value: JsonValue) -> Self {
        Self::eq(field, value)
    }

    /// Create a simple equality predicate filter.
    pub fn eq(field: impl Into<String>, value: JsonValue) -> Self {
        let mut conds = serde_json::Map::new();
        let mut op = serde_json::Map::new();
        op.insert("_eq".to_string(), value);
        conds.insert(field.into(), JsonValue::Object(op));
        Self::Predicate(conds)
    }

    /// Create a predicate filter directly from a conditions map.
    pub fn predicate(conditions: serde_json::Map<String, JsonValue>) -> Self {
        Self::Predicate(conditions)
    }
}

/// Evaluates a [`ReplicationFilter`] against a materialized document JSON object.
pub trait ReplicationFilterMatcher: Send + Sync {
    fn matches(
        &self,
        collection_id: &str,
        filter: &ReplicationFilter,
        document: &JsonValue,
    ) -> bool;
}

/// Default matcher that handles only the simple `{field: {"_eq": value}}` predicate shape.
///
/// Handles `Predicate` (single `_eq` per field); `Acp` → always false (not
/// evaluated in p2p).
pub struct EqOnlyFilterMatcher;

impl ReplicationFilterMatcher for EqOnlyFilterMatcher {
    fn matches(
        &self,
        _collection_id: &str,
        filter: &ReplicationFilter,
        document: &JsonValue,
    ) -> bool {
        match filter {
            ReplicationFilter::Predicate(conds) => {
                let Some(obj) = document.as_object() else {
                    return false;
                };
                conds.iter().all(|(field, condition)| {
                    let Some(op_map) = condition.as_object() else {
                        return false;
                    };
                    let Some(field_val) = obj.get(field) else {
                        return false;
                    };
                    op_map
                        .get("_eq")
                        .is_some_and(|expected| json_scalar_eq(field_val, expected))
                })
            }
            ReplicationFilter::Acp { .. } => false,
        }
    }
}

/// Numbers are compared numerically so a filter value of `2.0` matches a field
/// materialized as the integer `2` (Go-compatible JSON encodes whole-number
/// floats as integers), which raw `serde_json::Value` equality treats as unequal.
fn json_scalar_eq(a: &JsonValue, b: &JsonValue) -> bool {
    match (a, b) {
        (JsonValue::Number(x), JsonValue::Number(y)) => {
            // A whole-number float (2.0) materializes as an integer, so a float
            // filter value must match an integer field value. But compare two
            // integers exactly to avoid f64 precision loss above 2^53.
            if x.is_f64() || y.is_f64() {
                x.as_f64() == y.as_f64()
            } else {
                x == y
            }
        }
        _ => a == b,
    }
}

pub type ReplicationFilters = BTreeMap<String, ReplicationFilter>;

pub(crate) fn no_replication_filters(filters: &ReplicationFilters) -> bool {
    filters.is_empty()
}

/// Each chunk collection of a filtered parent, mapped to that parent, as IDs.
pub type ChunkSources = BTreeMap<String, String>;

fn no_chunk_sources(sources: &ChunkSources) -> bool {
    sources.is_empty()
}

/// Whether a replicator's filter lets a head through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Admit,
    /// The replicator is filtered and the document its filter reads is not at hand.
    NoDocument,
    FilterMiss,
}

impl From<ReplicatorStatus> for u8 {
    fn from(s: ReplicatorStatus) -> u8 {
        s as u8
    }
}

impl TryFrom<u8> for ReplicatorStatus {
    type Error = ReplicatorError;
    fn try_from(v: u8) -> Result<Self, Self::Error> {
        match v {
            0 => Ok(Self::Active),
            1 => Ok(Self::Inactive),
            other => Err(ReplicatorError::InvalidStatus(other)),
        }
    }
}

/// Go's `time.Time` zero value serializes as `"0001-01-01T00:00:00Z"`.
/// Used as the default `LastStatusChange` for freshly-created replicators
/// so the wire format stays identical to a Go-produced record.
fn go_time_zero() -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(1, 1, 1)
        .expect("year 0001-01-01 is a valid date")
        .and_hms_opt(0, 0, 0)
        .expect("00:00:00 is a valid time")
        .and_utc()
}

/// Accept either `null` or `[]` for list fields.
///
/// Go distinguishes `nil` (emits `null`) from empty `[]string{}` (emits `[]`);
/// Rust's `Vec<String>` collapses both into an empty Vec. On decode we accept
/// either so Rust-side parsing is tolerant of both Go-side cases.
pub fn null_as_empty_vec<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

/// Serde adapter that matches Go's `time.Time.MarshalJSON`.
///
/// Go's encoder uses `RFC3339Nano`, which strips trailing zeros from the
/// fractional seconds (e.g. 100 ms serializes as `.1`, 1 ms as `.001`).
/// Chrono's default serializer pads to 3/6/9 digits, which means a timestamp
/// like 100 ms round-trips as `.100` — byte-different from Go. Since the
/// whole point of this struct is a byte-exact match against Go's peerstore
/// output, we implement the Go rule ourselves on the write side. Decode
/// stays on chrono's default, which already accepts both forms.
mod go_time_serde {
    use super::*;

    pub fn serialize<S>(t: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        s.serialize_str(&format_go_time(t))
    }

    pub fn deserialize<'de, D>(d: D) -> Result<DateTime<Utc>, D::Error>
    where
        D: Deserializer<'de>,
    {
        DateTime::<Utc>::deserialize(d)
    }
}

fn format_go_time(t: &DateTime<Utc>) -> String {
    // `SecondsFormat::AutoSi` picks 0/3/6/9 digits; trim trailing zeros off
    // the fractional tail to match Go's RFC3339Nano rule.
    let formatted = t.to_rfc3339_opts(SecondsFormat::AutoSi, true);
    match formatted.find('.') {
        None => formatted,
        Some(dot_idx) => {
            let z_idx = formatted.len() - 1;
            let digits = &formatted[dot_idx + 1..z_idx];
            let trimmed = digits.trim_end_matches('0');
            if trimmed.is_empty() {
                format!("{}Z", &formatted[..dot_idx])
            } else {
                format!("{}.{}Z", &formatted[..dot_idx], trimmed)
            }
        }
    }
}

/// Information about a replicator peer.
///
/// Persisted to the peerstore as JSON, matching Go's `client.Replicator`
/// wire format exactly so a shared datastore can be read by either
/// implementation. See `defradb/client/replicator.go:18-24`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplicatorInfo {
    #[serde(rename = "ID")]
    pub id: String,

    #[serde(rename = "Addresses", default, deserialize_with = "null_as_empty_vec")]
    pub addresses: Vec<String>,

    #[serde(
        rename = "CollectionIDs",
        default,
        deserialize_with = "null_as_empty_vec"
    )]
    pub collections: Vec<String>,

    #[serde(rename = "Status", default)]
    pub status: ReplicatorStatus,

    #[serde(
        rename = "LastStatusChange",
        default = "go_time_zero",
        with = "go_time_serde"
    )]
    pub last_status_change: DateTime<Utc>,

    /// Optional Rust extension for filtered replication.
    ///
    /// Omitted when empty so unfiltered records remain byte-identical to Go's
    /// `client.Replicator` JSON. Go decoders ignore this field when present.
    #[serde(
        rename = "Filters",
        default,
        skip_serializing_if = "no_replication_filters"
    )]
    pub filters: ReplicationFilters,

    /// Rust extension: the chunk collections decided by their parent's filter.
    /// Omitted when empty, like `Filters`.
    #[serde(
        rename = "ChunkSources",
        default,
        skip_serializing_if = "no_chunk_sources"
    )]
    pub chunk_sources: ChunkSources,

    /// Runtime-only identity of the persisted registration this live record
    /// mirrors. Never persisted or compared: it lets cleanup fence on the
    /// exact registration it observed.
    #[serde(skip)]
    pub incarnation: Option<u64>,
}

impl PartialEq for ReplicatorInfo {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.addresses == other.addresses
            && self.collections == other.collections
            && self.status == other.status
            && self.last_status_change == other.last_status_change
            && self.filters == other.filters
            && self.chunk_sources == other.chunk_sources
    }
}

impl Eq for ReplicatorInfo {}

impl ReplicatorInfo {
    /// Create a new replicator info.
    ///
    /// Requires a non-empty collections list. A stored replicator can still
    /// have none (Go keeps one added before any collection existed, #2702);
    /// use [`ReplicatorInfo::from_raw`] for those, for records reconstructed
    /// from storage, and for test fixtures where validation is not desired.
    pub fn new(peer_id: impl ToString, collections: Vec<String>) -> crate::Result<Self> {
        Self::new_checked(peer_id, collections).map_err(crate::Error::from)
    }

    /// Create a new replicator info with per-collection filters.
    pub fn new_with_filters(
        peer_id: impl ToString,
        collections: Vec<String>,
        filters: ReplicationFilters,
    ) -> crate::Result<Self> {
        Self::new_with_filters_checked(peer_id, collections, filters).map_err(crate::Error::from)
    }

    /// Unchecked constructor for test fixtures and raw peerstore reads.
    ///
    /// Skips collection-non-empty validation and peer-id parsing. Leaves
    /// `status` at `Active` and `last_status_change` at Go's `time.Time{}`
    /// zero value; callers that care about those fields must set them
    /// explicitly. Real persisted data is normally decoded directly via
    /// `from_bytes`, which honors the on-wire values.
    pub fn from_raw(peer_id: String, collections: Vec<String>, addresses: Vec<String>) -> Self {
        Self {
            id: peer_id,
            addresses,
            collections,
            status: ReplicatorStatus::Active,
            last_status_change: go_time_zero(),
            filters: ReplicationFilters::new(),
            chunk_sources: ChunkSources::new(),
            incarnation: None,
        }
    }

    /// Unchecked constructor that preserves filter metadata.
    pub fn from_raw_with_filters(
        peer_id: String,
        collections: Vec<String>,
        addresses: Vec<String>,
        filters: ReplicationFilters,
    ) -> Self {
        Self {
            id: peer_id,
            addresses,
            collections,
            status: ReplicatorStatus::Active,
            last_status_change: go_time_zero(),
            filters,
            chunk_sources: ChunkSources::new(),
            incarnation: None,
        }
    }

    /// Pairs chunk collections with their filtered parents, as `(chunk, parent)` IDs.
    pub fn with_chunk_sources<I>(mut self, pairs: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        self.set_chunk_sources(pairs);
        self
    }

    /// [`Self::with_chunk_sources`] in place.
    pub fn set_chunk_sources<I>(&mut self, pairs: I)
    where
        I: IntoIterator<Item = (String, String)>,
    {
        self.chunk_sources = pairs.into_iter().collect();
        self.retain_chunk_sources();
    }

    // A pair whose parent is unfiltered or no longer replicated decides nothing.
    fn retain_chunk_sources(&mut self) {
        let (collections, filters) = (&self.collections, &self.filters);
        self.chunk_sources.retain(|chunks, parent| {
            filters.contains_key(parent)
                && collections.contains(chunks)
                && collections.contains(parent)
        });
    }

    /// Drops `collection_id` and its filter; a filtered parent takes its chunk collections too.
    pub fn remove_collection(&mut self, collection_id: &str) {
        let mut removed: Vec<String> = self
            .chunk_sources
            .iter()
            .filter(|(_, parent)| *parent == collection_id)
            .map(|(chunks, _)| chunks.clone())
            .collect();
        removed.push(collection_id.to_string());
        self.collections.retain(|id| !removed.contains(id));
        self.filters
            .retain(|collection, _| !removed.contains(collection));
        self.retain_chunk_sources();
    }

    pub fn is_filtered_for_collection(&self, collection_id: &str) -> bool {
        self.filters.contains_key(collection_id) || self.chunk_sources.contains_key(collection_id)
    }

    /// Whether `collection_id` is a chunk collection decided by its parent's filter.
    pub fn is_filtered_chunk(&self, collection_id: &str) -> bool {
        self.chunk_sources.contains_key(collection_id)
    }

    /// The scope this replicator is pushed heads at, and so acknowledges
    /// them at, for `collection_id`.
    pub fn ack_scope(&self, collection_id: &str, branchable: bool) -> crate::AckScope {
        crate::AckScope::new(self.is_filtered_for_collection(collection_id), branchable)
    }

    pub fn filter_for_collection(&self, collection_id: &str) -> Option<&ReplicationFilter> {
        self.filters.get(collection_id)
    }

    /// The filter that decides `collection_id`: a chunk collection's is its parent's.
    pub fn deciding_filter(&self, collection_id: &str) -> Option<&ReplicationFilter> {
        let deciding = self
            .chunk_sources
            .get(collection_id)
            .map_or(collection_id, String::as_str);
        self.filters.get(deciding)
    }

    /// Whether a head of `collection_id` goes here, judged by `decided_in`'s `document`.
    pub fn admission(
        &self,
        matcher: &dyn ReplicationFilterMatcher,
        collection_id: &str,
        decided_in: &str,
        document: Option<&JsonValue>,
    ) -> Admission {
        let deciding = self
            .chunk_sources
            .get(collection_id)
            .map_or(decided_in, String::as_str);
        let Some(filter) = self.filters.get(deciding) else {
            return Admission::Admit;
        };
        // A chunk has none of its parent's fields, so only the parent's document decides it.
        if deciding != decided_in {
            return Admission::NoDocument;
        }
        match document {
            None => Admission::NoDocument,
            Some(document) if matcher.matches(deciding, filter, document) => Admission::Admit,
            Some(_) => Admission::FilterMiss,
        }
    }

    pub fn matches_filter(
        &self,
        matcher: &dyn ReplicationFilterMatcher,
        collection_id: &str,
        document: &JsonValue,
    ) -> bool {
        self.admission(matcher, collection_id, collection_id, Some(document)) == Admission::Admit
    }

    /// Get the peer ID string (raw, possibly invalid).
    pub fn peer_id_str(&self) -> &str {
        &self.id
    }

    /// Raw address strings as persisted.
    pub fn addresses_str(&self) -> &[String] {
        &self.addresses
    }

    /// Update status and timestamp only when the state actually changes.
    pub fn set_status_if_changed(
        &mut self,
        status: ReplicatorStatus,
        changed_at: DateTime<Utc>,
    ) -> bool {
        if self.status == status {
            return false;
        }
        self.status = status;
        self.last_status_change = changed_at;
        true
    }

    /// Update status using Go's recovery-aware timestamp rule.
    ///
    /// Mirrors Go's `updateReplicatorStatus`
    /// (`defradb/internal/db/p2p/replicator.go:495`):
    /// - `Active → Inactive` stamps `Utc::now()`.
    /// - `Inactive → Active` resets to `time.Time{}` so a recovered record
    ///   serializes identically to a freshly-constructed one.
    ///
    /// Same-status calls leave the timestamp untouched.
    pub fn set_status_if_changed_now(&mut self, status: ReplicatorStatus) -> bool {
        let changed_at = match status {
            ReplicatorStatus::Inactive => Utc::now(),
            ReplicatorStatus::Active => go_time_zero(),
        };
        self.set_status_if_changed(status, changed_at)
    }

    /// The persisted bytes of a replicator row with `status` applied by
    /// [`set_status_if_changed_now`](Self::set_status_if_changed_now), or
    /// `None` when the row already has that status. A peerstore rewrite runs
    /// it inside the transaction that writes the result; it reads only the
    /// clock, so a re-run attempt can call it again.
    pub fn rewrite_status(
        bytes: &[u8],
        status: ReplicatorStatus,
    ) -> crate::error::Result<Option<Vec<u8>>> {
        let mut info =
            Self::from_bytes_checked(bytes).map_err(crate::error::Error::ReplicatorDecode)?;
        if !info.set_status_if_changed_now(status) {
            return Ok(None);
        }
        info.to_bytes_checked()
            .map(Some)
            .map_err(crate::error::Error::ReplicatorEncode)
    }

    /// Format `LastStatusChange` exactly like Go's `time.Time.MarshalJSON`.
    pub fn last_status_change_go_string(&self) -> String {
        format_go_time(&self.last_status_change)
    }

    /// Serialize to JSON bytes for peerstore persistence.
    ///
    /// Matches the byte layout Go produces via `encoding/json`
    /// (`defradb/internal/db/p2p/replicator.go:149`).
    pub fn to_bytes(&self) -> crate::Result<Vec<u8>> {
        self.to_bytes_checked().map_err(crate::Error::Json)
    }

    /// Deserialize from JSON bytes written by either Go or Rust.
    pub fn from_bytes(bytes: &[u8]) -> crate::Result<Self> {
        Self::from_bytes_checked(bytes).map_err(crate::Error::Json)
    }

    pub(crate) fn new_checked(
        peer_id: impl ToString,
        collections: Vec<String>,
    ) -> Result<Self, ReplicatorError> {
        if collections.is_empty() {
            return Err(ReplicatorError::EmptyCollections);
        }
        Ok(Self {
            id: peer_id.to_string(),
            addresses: Vec::new(),
            collections,
            status: ReplicatorStatus::Active,
            last_status_change: go_time_zero(),
            filters: ReplicationFilters::new(),
            chunk_sources: ChunkSources::new(),
            incarnation: None,
        })
    }

    pub(crate) fn new_with_filters_checked(
        peer_id: impl ToString,
        collections: Vec<String>,
        filters: ReplicationFilters,
    ) -> Result<Self, ReplicatorError> {
        let mut info = Self::new_checked(peer_id, collections)?;
        info.filters = filters;
        Ok(info)
    }

    pub(crate) fn to_bytes_checked(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub(crate) fn from_bytes_checked(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

#[cfg(test)]
#[path = "replicator_chunk_tests.rs"]
pub(crate) mod chunk_tests;
