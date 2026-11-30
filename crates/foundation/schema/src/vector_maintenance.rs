//! Configuration for deferred vector-index maintenance.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// When a vector index applies a write to its graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VectorIndexMaintenance {
    /// Apply the write in the writing transaction.
    #[default]
    Sync,
    /// Record the write in the pending set and apply it later.
    Deferred,
}

impl VectorIndexMaintenance {
    pub const ALL: &'static [Self] = &[Self::Sync, Self::Deferred];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "SYNC",
            Self::Deferred => "DEFERRED",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "" => Some(Self::Sync),
            _ => Self::ALL.iter().copied().find(|mode| mode.as_str() == name),
        }
    }

    pub fn is_sync(&self) -> bool {
        *self == Self::Sync
    }

    pub fn is_deferred(self) -> bool {
        self == Self::Deferred
    }
}

impl Serialize for VectorIndexMaintenance {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for VectorIndexMaintenance {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let name = String::deserialize(deserializer)?;
        Self::from_name(&name).ok_or_else(|| {
            D::Error::custom(format!(
                "vector index with unknown maintenance. Maintenance: {name}"
            ))
        })
    }
}

/// How many pending writes a deferred vector index may hold.
///
/// Go uses three ranges: a negative limit means no limit, zero means the graph
/// is updated inline, and a positive limit rejects a write retryably once the
/// pending set has reached that size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredVectorIndexConfig {
    #[serde(rename = "PendingLimit", default = "default_pending_limit")]
    pub pending_limit: i64,
}

fn default_pending_limit() -> i64 {
    -1
}

impl Default for DeferredVectorIndexConfig {
    fn default() -> Self {
        Self {
            pending_limit: default_pending_limit(),
        }
    }
}

impl DeferredVectorIndexConfig {
    pub fn new(pending_limit: i64) -> Self {
        Self { pending_limit }
    }

    pub fn is_no_limit(self) -> bool {
        self.pending_limit < 0
    }

    pub fn updates_inline(self) -> bool {
        self.pending_limit == 0
    }

    pub fn limit(self) -> Option<u64> {
        (self.pending_limit > 0).then_some(self.pending_limit as u64)
    }
}
