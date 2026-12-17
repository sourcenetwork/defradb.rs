/// Core KV types and traits for the storage layer.
///
/// This module provides the foundational abstractions for key-value storage,
/// including the Key trait for typed keys and iteration options.
use std::fmt;
use std::sync::Arc;

/// Trait for keys that can be serialized to bytes.
///
/// All key types in the storage layer must implement this trait to convert
/// their logical representation into a byte sequence for storage.
pub trait Key: Send + Sync {
    /// Convert the key to its byte representation.
    ///
    /// This method should produce a deterministic byte sequence that:
    /// - Uniquely identifies the key
    /// - Maintains lexicographic ordering where appropriate
    /// - Can be used directly as a storage key
    fn bytes(&self) -> Vec<u8>;

    /// Convert the key to a human-readable string representation.
    ///
    /// This is primarily used for debugging and logging purposes.
    fn to_string(&self) -> String {
        format!("{:?}", self.bytes())
    }
}

/// Marker trait for implementing Key on basic types.
impl Key for Vec<u8> {
    fn bytes(&self) -> Vec<u8> {
        self.clone()
    }

    fn to_string(&self) -> String {
        String::from_utf8_lossy(self).to_string()
    }
}

impl Key for &[u8] {
    fn bytes(&self) -> Vec<u8> {
        self.to_vec()
    }

    fn to_string(&self) -> String {
        String::from_utf8_lossy(self).to_string()
    }
}

/// Options for configuring iterators over key-value pairs.
///
/// Iterators can be configured with various filters and behaviors:
/// - Prefix scanning: Only iterate keys with a specific prefix
/// - Range queries: Iterate keys within a lexicographic range
/// - Reverse iteration: Iterate in descending order
/// - Keys-only mode: Skip fetching values for performance
///
/// Use the builder methods to construct IterOptions instead of accessing fields directly.
#[derive(Debug, Clone)]
pub struct IterOptions {
    /// Only iterate keys with this prefix.
    ///
    /// When set, only keys starting with this byte sequence will be returned.
    /// This is more efficient than filtering after iteration.
    prefix: Option<Vec<u8>>,

    /// Start iteration at this key (inclusive).
    ///
    /// Keys lexicographically less than this value will be skipped.
    /// Can be combined with `end` for range queries.
    start: Option<Vec<u8>>,

    /// End iteration before this key (exclusive).
    ///
    /// Keys lexicographically greater than or equal to this value will not be returned.
    /// Can be combined with `start` for range queries.
    end: Option<Vec<u8>>,

    /// Iterate in reverse (descending) order.
    ///
    /// When true, keys are returned in descending lexicographic order.
    /// This affects how `start` and `end` are interpreted.
    reverse: bool,

    /// Only iterate keys without fetching values.
    ///
    /// When true, the iterator will not fetch values from storage,
    /// improving performance when only keys are needed.
    keys_only: bool,
    /// Validate consumed ranges, including absent keys, in a writing transaction.
    validated: bool,
    /// Validate a key the transaction later merges into inside the scanned
    /// range over these value parts only.
    parts: Option<Box<[u32]>>,
    /// Whether the iterator spends its own cooperative yield budget as it
    /// walks. A caller that budgets the scan itself turns this off, so only
    /// its own slices end the walk.
    cooperative_yield: bool,
}

impl Default for IterOptions {
    fn default() -> Self {
        Self {
            prefix: None,
            start: None,
            end: None,
            reverse: false,
            keys_only: false,
            validated: false,
            parts: None,
            cooperative_yield: true,
        }
    }
}

impl IterOptions {
    /// Create a new IterOptions with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the iterator yields cooperatively as it walks, by default.
    /// Turn it off for a scan whose caller spends its own yield budget.
    pub fn with_cooperative_yield(mut self, cooperative_yield: bool) -> Self {
        self.cooperative_yield = cooperative_yield;
        self
    }

    /// Whether the iterator spends its own cooperative yield budget.
    pub fn cooperative_yield(&self) -> bool {
        self.cooperative_yield
    }

    /// Set the prefix filter for this iterator.
    pub fn with_prefix(mut self, prefix: Vec<u8>) -> Self {
        self.prefix = Some(prefix);
        self
    }

    /// Set the start key (inclusive) for this iterator.
    pub fn with_start(mut self, start: Vec<u8>) -> Self {
        self.start = Some(start);
        self
    }

    /// Set the end key (exclusive) for this iterator.
    pub fn with_end(mut self, end: Vec<u8>) -> Self {
        self.end = Some(end);
        self
    }

    /// Enable reverse iteration.
    pub fn with_reverse(mut self, reverse: bool) -> Self {
        self.reverse = reverse;
        self
    }

    /// Enable keys-only mode (don't fetch values).
    pub fn with_keys_only(mut self, keys_only: bool) -> Self {
        self.keys_only = keys_only;
        self
    }

    /// Validate the consumed range against concurrent inserts, updates and deletes.
    /// Read-only snapshots remain write-free and never conflict.
    pub fn with_validation(mut self, validated: bool) -> Self {
        self.validated = validated;
        self
    }

    pub fn validated(&self) -> bool {
        self.validated
    }

    /// Scan for a decision that used only these parts of the values it reads
    /// (sorted part IDs of the value's merge operator): a key the transaction
    /// later merges into inside the scanned range is validated over these
    /// parts only, and one it puts or deletes there in whole. With no parts
    /// the scan validates nothing. A validated scan ignores this.
    pub fn with_parts(mut self, parts: Option<Box<[u32]>>) -> Self {
        self.parts = parts;
        self
    }

    /// The parts a scan's decision used, if it named them.
    pub fn parts(&self) -> Option<&[u32]> {
        self.parts.as_deref()
    }

    /// These options with each bound (prefix, start and end) passed through
    /// `map` and every other option kept: how a view scopes a scan to its
    /// keyspace.
    pub fn map_keys<F>(mut self, map: F) -> Self
    where
        F: MapKeysCallback,
    {
        self.prefix = self.prefix.as_deref().map(&map);
        self.start = self.start.as_deref().map(&map);
        self.end = self.end.as_deref().map(&map);
        self
    }

    /// Get the prefix filter, if set.
    pub fn prefix(&self) -> Option<&[u8]> {
        self.prefix.as_deref()
    }

    /// Get the start key, if set.
    pub fn start(&self) -> Option<&[u8]> {
        self.start.as_deref()
    }

    /// Get the end key, if set.
    pub fn end(&self) -> Option<&[u8]> {
        self.end.as_deref()
    }

    /// Check if reverse iteration is enabled.
    pub fn reverse(&self) -> bool {
        self.reverse
    }

    /// Check if keys-only mode is enabled.
    pub fn keys_only(&self) -> bool {
        self.keys_only
    }
}

impl fmt::Display for IterOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IterOptions {{ ")?;
        if let Some(ref prefix) = self.prefix {
            write!(f, "prefix: {:?}, ", String::from_utf8_lossy(prefix))?;
        }
        if let Some(ref start) = self.start {
            write!(f, "start: {:?}, ", String::from_utf8_lossy(start))?;
        }
        if let Some(ref end) = self.end {
            write!(f, "end: {:?}, ", String::from_utf8_lossy(end))?;
        }
        write!(
            f,
            "reverse: {}, keys_only: {} }}",
            self.reverse, self.keys_only
        )
    }
}

pub trait MapKeysCallback: Fn(&[u8]) -> Vec<u8> {}

impl<CallbackImplementation> MapKeysCallback for CallbackImplementation where
    CallbackImplementation: Fn(&[u8]) -> Vec<u8> + ?Sized
{
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_iter_options_builder() {
        let opts = IterOptions::new()
            .with_prefix(b"test".to_vec())
            .with_start(b"a".to_vec())
            .with_end(b"z".to_vec())
            .with_reverse(true)
            .with_keys_only(true);

        assert_eq!(opts.prefix(), Some(b"test".as_slice()));
        assert_eq!(opts.start(), Some(b"a".as_slice()));
        assert_eq!(opts.end(), Some(b"z".as_slice()));
        assert!(opts.reverse());
        assert!(opts.keys_only());
    }

    #[test]
    fn test_key_trait_vec() {
        let key = b"test_key".to_vec();
        assert_eq!(key.bytes(), b"test_key".to_vec());
    }

    #[test]
    fn test_key_trait_slice() {
        let key: &[u8] = b"test_key";
        assert_eq!(key.bytes(), b"test_key".to_vec());
    }

    #[test]
    fn test_iter_options_display() {
        let opts = IterOptions::new()
            .with_prefix(b"pre".to_vec())
            .with_reverse(true);

        let display = format!("{}", opts);
        assert!(display.contains("prefix"));
        assert!(display.contains("reverse: true"));
    }
}

/// Layout of an append-only journal. Entry keys append a zero-padded, 20-digit
/// decimal position to the entry prefix; positions are assigned only at commit.
///
/// Clones share one layout, and an append hands the engine that shared
/// layout rather than a copy of it.
#[derive(Debug, Clone)]
pub struct AppendLog(Arc<LogKeys>);

/// The keys an [`AppendLog`] names, shared by its clones.
#[derive(Debug)]
pub(crate) struct LogKeys {
    pub(crate) head_key: Vec<u8>,
    pub(crate) entry_prefix: Vec<u8>,
}

impl AppendLog {
    pub fn new(head_key: Vec<u8>, entry_prefix: Vec<u8>) -> Self {
        Self(Arc::new(LogKeys {
            head_key,
            entry_prefix,
        }))
    }

    pub fn head_key(&self) -> &[u8] {
        &self.0.head_key
    }

    pub fn entry_prefix(&self) -> &[u8] {
        &self.0.entry_prefix
    }

    pub fn prefixed(&self, prefix: &[u8]) -> Self {
        Self::new(
            [prefix, self.head_key()].concat(),
            [prefix, self.entry_prefix()].concat(),
        )
    }

    /// The key of the entry at `position`, as the engine writes it.
    pub fn entry_key(&self, position: u64) -> Vec<u8> {
        [self.entry_prefix(), format!("{position:020}").as_bytes()].concat()
    }

    /// The shared layout, as the engine takes it.
    pub(crate) fn keys(&self) -> &Arc<LogKeys> {
        &self.0
    }
}
