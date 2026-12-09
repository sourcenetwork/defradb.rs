//! What the drain keeps per query besides its log: the tree's root with the
//! roots it superseded, and the backfill's place.

use datastore::NamespaceView;
use prolly::Hash;
use storage::keys::sync_query::{sync_query_fill_key, sync_query_root_key};

use super::error::{Error, Result};

/// How many superseded roots a tree keeps live, so a reader that started on
/// one can finish.
pub(crate) const SUPERSEDED: usize = 4;

/// A query's tree root and the roots it superseded, newest first, with the
/// number of pages and backfill restarts applied to the tree. Every apply
/// moves the generation, so a page planned before another one applied finds
/// the record changed even when the root came back to the same hash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RootRecord {
    pub(crate) root: Option<Hash>,
    pub(crate) superseded: Vec<Hash>,
    pub(crate) generation: u64,
}

impl RootRecord {
    /// The record read validated, so a drain of the same tree that commits
    /// first makes this one run again.
    pub(crate) async fn load(
        datastore: &NamespaceView,
        collection: u32,
        query: u32,
    ) -> Result<Self> {
        match datastore
            .get(&sync_query_root_key(collection, query))
            .await?
        {
            Some(bytes) => Self::decode(&bytes),
            None => Ok(Self::default()),
        }
    }

    pub(crate) async fn store(
        &self,
        datastore: &NamespaceView,
        collection: u32,
        query: u32,
    ) -> Result<()> {
        let key = sync_query_root_key(collection, query);
        if *self == Self::default() {
            datastore.delete(&key).await?;
        } else {
            datastore.set(&key, &self.encode()).await?;
        }
        Ok(())
    }

    /// The record after the tree moved to `root`, one generation on.
    pub(crate) fn moved_to(&self, root: Option<Hash>) -> Self {
        let superseded = if root == self.root {
            self.superseded.clone()
        } else {
            self.root
                .iter()
                .chain(&self.superseded)
                .filter(|hash| Some(**hash) != root)
                .copied()
                .take(SUPERSEDED)
                .collect()
        };
        Self {
            root,
            superseded,
            generation: self.generation + 1,
        }
    }

    /// The same tree, one generation on: a page planned before this record
    /// was stored finds it changed.
    pub(crate) fn advanced(&self) -> Self {
        Self {
            generation: self.generation + 1,
            ..self.clone()
        }
    }

    /// Every root a reader may still walk: the current one, then the
    /// superseded ones.
    pub(crate) fn live(&self) -> Vec<Hash> {
        self.root.iter().chain(&self.superseded).copied().collect()
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(10 + 32 * (1 + self.superseded.len()));
        out.extend_from_slice(&self.generation.to_be_bytes());
        match self.root {
            Some(root) => {
                out.push(1);
                out.extend_from_slice(&root.0);
            }
            None => out.push(0),
        }
        out.push(self.superseded.len() as u8);
        for hash in &self.superseded {
            out.extend_from_slice(&hash.0);
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let malformed = || Error::Database(format!("malformed sync query root record {bytes:?}"));
        let hash = |at: usize| -> Result<Hash> {
            let slice = bytes.get(at..at + 32).ok_or_else(malformed)?;
            Ok(Hash(slice.try_into().map_err(|_| malformed())?))
        };
        let generation = u64::from_be_bytes(
            bytes
                .get(..8)
                .and_then(|slice| slice.try_into().ok())
                .ok_or_else(malformed)?,
        );
        let (root, rest) = match bytes.get(8) {
            Some(0) => (None, 9),
            Some(1) => (Some(hash(9)?), 41),
            _ => return Err(malformed()),
        };
        let count = usize::from(*bytes.get(rest).ok_or_else(malformed)?);
        if bytes.len() != rest + 1 + 32 * count {
            return Err(malformed());
        }
        let superseded = (0..count)
            .map(|i| hash(rest + 1 + 32 * i))
            .collect::<Result<_>>()?;
        Ok(Self {
            root,
            superseded,
            generation,
        })
    }
}

/// Where a query's backfill stands: the fence above every document short ID
/// handed out before the backfill began, once reserved, and the last short ID
/// it covered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fill {
    pub(crate) fence: Option<u64>,
    pub(crate) after: Option<u64>,
}

impl Fill {
    /// The backfill still owed, read validated, or `None` once it is done.
    pub(crate) async fn load(
        datastore: &NamespaceView,
        collection: u32,
        query: u32,
    ) -> Result<Option<Self>> {
        let Some(bytes) = datastore
            .get(&sync_query_fill_key(collection, query))
            .await?
        else {
            return Ok(None);
        };
        let word = |at: usize| -> Option<Option<u64>> {
            match bytes.get(at)? {
                0 => Some(None),
                _ => Some(Some(u64::from_be_bytes(
                    bytes.get(at + 1..at + 9)?.try_into().ok()?,
                ))),
            }
        };
        match (bytes.len(), word(0), word(9)) {
            (18, Some(fence), Some(after)) => Ok(Some(Self { fence, after })),
            _ => Err(Error::Database(format!(
                "malformed sync query backfill record {bytes:?}"
            ))),
        }
    }

    pub(crate) async fn store(
        &self,
        datastore: &NamespaceView,
        collection: u32,
        query: u32,
    ) -> Result<()> {
        let mut out = Vec::with_capacity(18);
        for word in [self.fence, self.after] {
            out.push(u8::from(word.is_some()));
            out.extend_from_slice(&word.unwrap_or_default().to_be_bytes());
        }
        datastore
            .set(&sync_query_fill_key(collection, query), &out)
            .await?;
        Ok(())
    }

    pub(crate) async fn finish(
        datastore: &NamespaceView,
        collection: u32,
        query: u32,
    ) -> Result<()> {
        datastore
            .delete(&sync_query_fill_key(collection, query))
            .await?;
        Ok(())
    }
}
