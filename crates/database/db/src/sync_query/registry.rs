//! A collection's sync query registrations: the one key every write to the
//! collection reads, so a registration that commits first makes the write
//! run again and note its documents (`proofs/tla/QueryTreeMaintenance.tla`).

use datastore::NamespaceView;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use storage::corekv::IterOptions;
use storage::keys::sync_query::{sync_query_registry_key, SYNC_QUERY_REGISTRY_PREFIX};

use super::error::{Error, Result};

/// The queries registered on one collection.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Registry {
    /// The short ID the next registration takes. It only grows, so a query
    /// registered again after a removal gets keys and a tree of its own.
    pub(crate) next: u32,
    /// The collection's name when its last query registered, which names
    /// it while it has no active version.
    pub(crate) name: String,
    /// The collection's ID.
    pub(crate) collection_id: String,
    pub(crate) queries: Vec<Registered>,
}

/// One registered query.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Registered {
    pub(crate) short: u32,
    /// The query's ID as 64 lowercase hex characters.
    pub(crate) id: String,
    pub(crate) filter: Value,
    /// Removed by its user; the drain is deleting its tree. Writes no longer
    /// note it.
    pub(crate) removing: bool,
}

impl Registry {
    /// The collection's registrations, read validated: a registration or
    /// removal that commits first makes the reader's transaction run again.
    pub(crate) async fn load(systemstore: &NamespaceView, collection: u32) -> Result<Self> {
        match systemstore
            .get(&sync_query_registry_key(collection))
            .await?
        {
            Some(bytes) => decode(collection, &bytes),
            None => Ok(Self::default()),
        }
    }

    pub(crate) async fn store(&self, systemstore: &NamespaceView, collection: u32) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|error| Error::Registry {
            collection,
            reason: error.to_string(),
        })?;
        systemstore
            .set(&sync_query_registry_key(collection), &bytes)
            .await?;
        Ok(())
    }

    /// The queries writes note: every one not being removed.
    pub(crate) fn active(&self) -> impl Iterator<Item = &Registered> {
        self.queries.iter().filter(|query| !query.removing)
    }

    pub(crate) fn query(&self, short: u32) -> Option<&Registered> {
        self.queries.iter().find(|query| query.short == short)
    }
}

/// Every collection's registrations, by collection root ID. `validated`
/// makes a registration that commits first, on any collection, run the
/// reader again.
pub(crate) async fn all(
    systemstore: &NamespaceView,
    validated: bool,
) -> Result<Vec<(u32, Registry)>> {
    let options = IterOptions::default()
        .with_prefix(SYNC_QUERY_REGISTRY_PREFIX.to_vec())
        .with_validation(validated);
    let mut iter = systemstore.iterator(options).await?;
    let mut registries = Vec::new();
    let read = async {
        while let Some(pair) = iter.next().await? {
            let suffix = &pair.key[SYNC_QUERY_REGISTRY_PREFIX.len()..];
            let collection = std::str::from_utf8(suffix)
                .ok()
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| Error::Registry {
                    collection: 0,
                    reason: format!("a registration key ends in {suffix:?}"),
                })?;
            registries.push((collection, decode(collection, &pair.value)?));
        }
        Ok::<_, Error>(())
    };
    let read = read.await;
    iter.close().await?;
    read.map(|()| registries)
}

fn decode(collection: u32, bytes: &[u8]) -> Result<Registry> {
    serde_json::from_slice(bytes).map_err(|error| Error::Registry {
        collection,
        reason: error.to_string(),
    })
}
