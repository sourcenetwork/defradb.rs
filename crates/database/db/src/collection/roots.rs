//! A collection lifetime has one local root. Only its mapping belongs to the
//! definition transaction; a reservation survives an abort or a lost commit.

use std::ops::Range;

use datastore::NamespaceView;
use storage::corekv::{IterOptions, Key, Store};
use storage::keys::systemstore::{CollectionID, CollectionIDSequenceKey};

use super::load_persisted_collection_short_id;
use crate::{Error, Result, DB};

// Regolith exclusively owns this u64 counter. The legacy sequence is read-only.
const ROOT_SEQUENCE: &[u8] = b"s/seq/collection-root";

/// A retry starts again at the beginning of the same reservation. A patch
/// only knows how many roots it may need after applying its operations.
pub(crate) struct CollectionRoots {
    pub(crate) ids: Range<u64>,
    pub(crate) count: usize,
}

impl DB {
    /// Seed from both the last ID issued (including deleted collections) and
    /// all live mappings, even inactive versions and migration placeholders.
    /// Separate handles can skip IDs but never move the allocator backwards.
    pub(crate) async fn initialize_collection_roots(&self) -> Result<()> {
        self.collection_roots_initialized
            .get_or_try_init(self.seed_collection_roots())
            .await?;
        Ok(())
    }

    async fn seed_collection_roots(&self) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let floor = legacy_high_water(&txn.systemstore()?).await?;
        txn.discard()?;
        if floor != 0 {
            let store = self.store();
            let next = store
                .allocate(ROOT_SEQUENCE, 0)
                .await
                .map_err(Error::Storage)?
                .start;
            if next <= floor {
                store
                    .allocate(ROOT_SEQUENCE, floor + 1 - next)
                    .await
                    .map_err(Error::Storage)?;
            }
        }
        Ok(())
    }

    pub(crate) async fn reserve_collection_roots(&self, count: usize) -> Result<Range<u64>> {
        if count == 0 {
            return Ok(0..0);
        }
        // DB::new and DB::from_arc do not run the open sequence.
        self.initialize_collection_roots().await?;
        self.store()
            .allocate(ROOT_SEQUENCE, count as u64)
            .await
            .map_err(Error::Storage)
    }

    /// Resolve a mapping or create it in a non-retried transaction.
    pub async fn ensure_persisted_collection_short_id(
        &self,
        systemstore: &NamespaceView,
        collection_id: &str,
    ) -> Result<u32> {
        self.assign_collection_root(systemstore, collection_id, None)
            .await
    }

    pub(crate) async fn assign_collection_root(
        &self,
        systemstore: &NamespaceView,
        collection_id: &str,
        roots: Option<&mut CollectionRoots>,
    ) -> Result<u32> {
        if let Some(id) = load_persisted_collection_short_id(systemstore, collection_id).await? {
            return Ok(id);
        }
        let id = match roots {
            Some(roots) => roots
                .ids
                .next()
                .ok_or(Error::NeedsCollectionRoots(roots.count))?,
            None => self.reserve_collection_roots(1).await?.start,
        };
        let id = u32::try_from(id)
            .map_err(|_| Error::Other("collection short-ID sequence exhausted".into()))?;
        systemstore
            .set(
                &CollectionID::new(collection_id).bytes(),
                id.to_string().as_bytes(),
            )
            .await
            .map_err(Error::from)?;
        Ok(id)
    }
}

fn decode_legacy_sequence(raw: &[u8]) -> Result<u32> {
    if let Ok(bytes) = raw.try_into() {
        return Ok(u32::from_be_bytes(bytes));
    }
    let bytes = raw
        .try_into()
        .map_err(|_| Error::Other("invalid persisted collection short-ID sequence".into()))?;
    let value = u64::from_be_bytes(bytes);
    u32::try_from(value).map_err(|_| {
        Error::Other(format!(
            "persisted collection short-ID sequence {value} exceeds u32::MAX ({})",
            u32::MAX
        ))
    })
}

async fn legacy_high_water(systemstore: &NamespaceView) -> Result<u64> {
    let mut floor = match systemstore.get(&CollectionIDSequenceKey.bytes()).await? {
        Some(raw) => decode_legacy_sequence(&raw)?,
        None => 0,
    };
    let mut mappings = systemstore
        .iterator(IterOptions::new().with_prefix(CollectionID::short_id_prefix()))
        .await?;
    while let Some(pair) = mappings.next().await.map_err(Error::Storage)? {
        let id = std::str::from_utf8(&pair.value)
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .ok_or_else(|| Error::Other("invalid persisted collection short ID".into()))?;
        floor = floor.max(id);
    }
    mappings.close().await.map_err(Error::Storage)?;
    Ok(u64::from(floor))
}
