//! Registering, listing, removing and inspecting sync queries.

use std::fmt;

use datastore::NamespaceView;
use schema::CollectionVersion;
use serde_json::Value;
use storage::corekv::Key as _;
use storage::keys::sync_query::sync_query_log;
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};

use super::error::{Error, Result};
use super::filter::validate;
use super::id::QueryId;
use super::kind::{collection_names, target};
use super::record::{Fill, RootRecord};
use super::registry::{self, Registered, Registry};
use crate::database::DB;

/// At most this many queries on one collection.
pub const MAX_PER_COLLECTION: usize = 16;
/// At most this many queries on one node.
pub const MAX_PER_NODE: usize = 256;

/// A registered sync query.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncQuery {
    /// 64 lowercase hex characters, the same on every node.
    pub id: String,
    pub collection: String,
    pub collection_id: String,
    pub filter: Value,
    pub state: SyncQueryState,
}

/// Whether a query's tree has taken in the documents that existed when it
/// was registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncQueryState {
    Backfilling,
    Live,
}

impl fmt::Display for SyncQueryState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Backfilling => "backfilling",
            Self::Live => "live",
        })
    }
}

/// How current a query's tree is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncQueryStatus {
    pub id: String,
    pub state: SyncQueryState,
    /// The tree's root as 64 lowercase hex characters, or `None` while the
    /// tree is empty.
    pub root: Option<String>,
    /// Noted documents the drain has not applied yet.
    pub waiting: usize,
    /// Whether the root stands for every write the node has committed: the
    /// backfill is done and nothing waits.
    pub complete: bool,
}

impl DB {
    /// Registers `filter` on the collection named `collection`, or returns
    /// the query already registered with the same ID.
    pub async fn add_sync_query(
        &self,
        collection: &str,
        filter: Value,
    ) -> crate::Result<SyncQuery> {
        let found = self
            .get_collection(collection)?
            .ok_or_else(|| Error::CollectionNotFound(collection.to_string()))?;
        refuse_unnoted(found.schema())?;
        validate(&filter, found.schema())?;
        let id = QueryId::of(found.collection_id(), &filter).to_string();
        let name = collection.to_string();
        let collection_id = found.collection_id().to_string();
        let attempt_filter = filter.clone();
        let attempt_id = id.clone();
        self.ready_to_begin().await?;
        let registration = datastore::transact(
            self.store().as_ref(),
            self.options().retry_options(),
            move |txn| {
                let (id, filter, name) = (attempt_id.clone(), attempt_filter.clone(), name.clone());
                let collection_id = collection_id.clone();
                Box::pin(async move {
                    register(txn, &name, &collection_id, id, filter)
                        .await
                        .map_err(datastore::Error::Abort)
                })
            },
        )
        .await
        .map_err(|error| error.into_abort().unwrap_or_else(Error::from))?;
        self.owed
            .requests
            .request(target(registration.root_id, registration.short));
        Ok(SyncQuery {
            id,
            collection: collection.to_string(),
            collection_id: found.collection_id().to_string(),
            filter: registration.filter,
            state: state(registration.backfilling),
        })
    }

    /// Every registered query not being removed, ordered by ID. A query on
    /// a collection with no active version is listed under the name the
    /// collection had when it registered.
    pub async fn list_sync_queries(&self) -> crate::Result<Vec<SyncQuery>> {
        let names = collection_names(self)?;
        let snapshot = self.new_txn(true).await?;
        let read = async {
            let datastore = snapshot.datastore()?;
            let mut queries = Vec::new();
            for (root_id, registry) in registry::all(&snapshot.systemstore()?, false).await? {
                let name = names.get(&root_id).unwrap_or(&registry.name);
                for query in registry.active() {
                    let fill = Fill::load(&datastore, root_id, query.short).await?;
                    queries.push(SyncQuery {
                        id: query.id.clone(),
                        collection: name.clone(),
                        collection_id: registry.collection_id.clone(),
                        filter: query.filter.clone(),
                        state: state(fill.is_some()),
                    });
                }
            }
            Ok::<_, Error>(queries)
        };
        let queries = read.await;
        let _ = snapshot.discard();
        let mut queries = queries?;
        queries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(queries)
    }

    /// Removes the query `id` at once; the drain then deletes its tree.
    pub async fn remove_sync_query(&self, id: &str) -> crate::Result<()> {
        let not_found = || Error::NotFound(id.to_string());
        let wanted = QueryId::parse(id).ok_or_else(not_found)?.to_string();
        self.ready_to_begin().await?;
        let removed = datastore::transact(
            self.store().as_ref(),
            self.options().retry_options(),
            move |txn| {
                let wanted = wanted.clone();
                Box::pin(async move { remove(txn, &wanted).await.map_err(datastore::Error::Abort) })
            },
        )
        .await
        .map_err(|error| error.into_abort().unwrap_or_else(Error::from))?;
        let (root_id, short) = removed.ok_or_else(not_found)?;
        self.owed.requests.request(target(root_id, short));
        Ok(())
    }

    /// How current the tree of the query `id` is.
    pub async fn sync_query_status(&self, id: &str) -> crate::Result<SyncQueryStatus> {
        let not_found = || Error::NotFound(id.to_string());
        let wanted = QueryId::parse(id).ok_or_else(not_found)?.to_string();
        let snapshot = self.new_txn(true).await?;
        let read = async {
            let datastore = snapshot.datastore()?;
            let registries = registry::all(&snapshot.systemstore()?, false).await?;
            let Some((root_id, query)) = find(&registries, &wanted) else {
                return Ok(None);
            };
            let record = RootRecord::load(&datastore, root_id, query.short).await?;
            let fill = Fill::load(&datastore, root_id, query.short).await?;
            let log = sync_query_log(root_id, query.short);
            let waiting = crate::owed::waiting(&datastore, &log, usize::MAX)
                .await?
                .len();
            Ok::<_, Error>(Some(SyncQueryStatus {
                id: query.id.clone(),
                state: state(fill.is_some()),
                root: record.root.map(|root| hex::encode(root.0)),
                waiting,
                complete: fill.is_none() && waiting == 0,
            }))
        };
        let status = read.await;
        let _ = snapshot.discard();
        Ok(status?.ok_or_else(not_found)?)
    }
}

fn state(backfilling: bool) -> SyncQueryState {
    if backfilling {
        SyncQueryState::Backfilling
    } else {
        SyncQueryState::Live
    }
}

/// The collection and the active registration of the query `id`.
fn find<'r>(registries: &'r [(u32, Registry)], id: &str) -> Option<(u32, &'r Registered)> {
    registries.iter().find_map(|(root_id, registry)| {
        registry
            .active()
            .find(|query| query.id == id)
            .map(|query| (*root_id, query))
    })
}

/// What a registration attempt settled: the collection and short ID of the
/// query, whether its backfill is owed, and the filter it was registered
/// with.
struct Registration {
    root_id: u32,
    short: u32,
    backfilling: bool,
    filter: Value,
}

/// One attempt of a registration. The filter is checked again against the
/// active version read in the attempt, validated, so a schema change that
/// commits first makes the registration run again against the new version.
/// The collection's root ID comes from the same attempt, so a collection
/// deleted and added again under the same ID registers under its new root.
async fn register(
    txn: &mut datastore::BasicTxn,
    name: &str,
    collection_id: &str,
    id: String,
    filter: Value,
) -> Result<Registration> {
    let datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let mut version = active_version(&systemstore, name)
        .await?
        .filter(|version| version.collection_id == collection_id)
        .ok_or_else(|| Error::CollectionNotFound(name.to_string()))?;
    crate::collection::populate_collection_root_id(&systemstore, &mut version).await?;
    let root_id = version.root_id;
    refuse_unnoted(&version)?;
    validate(&filter, &version)?;
    let mut registry = Registry::load(&systemstore, root_id).await?;
    if let Some(query) = registry.active().find(|query| query.id == id) {
        let short = query.short;
        let filter = query.filter.clone();
        let fill = Fill::load(&datastore, root_id, short).await?;
        return Ok(Registration {
            root_id,
            short,
            backfilling: fill.is_some(),
            filter,
        });
    }
    if registry.queries.len() >= MAX_PER_COLLECTION {
        return Err(Error::TooManyOnCollection {
            collection: name.to_string(),
            limit: MAX_PER_COLLECTION,
        });
    }
    let on_node: usize = registry::all(&systemstore, true)
        .await?
        .iter()
        .map(|(_, registry)| registry.queries.len())
        .sum();
    if on_node >= MAX_PER_NODE {
        return Err(Error::TooManyOnNode(MAX_PER_NODE));
    }
    let short = registry.next;
    registry.next += 1;
    registry.name = name.to_string();
    registry.collection_id = collection_id.to_string();
    registry.queries.push(Registered {
        short,
        id,
        filter: filter.clone(),
        removing: false,
    });
    registry.store(&systemstore, root_id).await?;
    Fill::default().store(&datastore, root_id, short).await?;
    Ok(Registration {
        root_id,
        short,
        backfilling: true,
        filter,
    })
}

/// One attempt of a removal: the removed query's collection and short ID, or
/// `None` when no active query has the ID.
async fn remove(txn: &mut datastore::BasicTxn, id: &str) -> Result<Option<(u32, u32)>> {
    let systemstore = txn.systemstore();
    let registries = registry::all(&systemstore, false).await?;
    let Some((root_id, short)) =
        find(&registries, id).map(|(root_id, query)| (root_id, query.short))
    else {
        return Ok(None);
    };
    let mut registry = Registry::load(&systemstore, root_id).await?;
    let Some(query) = registry
        .queries
        .iter_mut()
        .find(|query| query.short == short && !query.removing)
    else {
        return Ok(None);
    };
    query.removing = true;
    registry.store(&systemstore, root_id).await?;
    Ok(Some((root_id, short)))
}

/// The active version of the collection named `name`, read validated.
pub(super) async fn active_version(
    systemstore: &NamespaceView,
    name: &str,
) -> Result<Option<CollectionVersion>> {
    let Some(named) = systemstore
        .get(&CollectionNameKey::new(name).bytes())
        .await?
    else {
        return Ok(None);
    };
    let decode = |bytes: &[u8]| {
        serde_json::from_slice::<CollectionVersion>(bytes)
            .map_err(|error| Error::Database(format!("collection {name}: {error}")))
    };
    // Older stores keep the whole definition at the name key.
    if named.first() == Some(&b'{') {
        return decode(&named).map(Some);
    }
    let version_id = std::str::from_utf8(&named)
        .map_err(|error| Error::Database(format!("collection {name}: {error}")))?;
    match systemstore
        .get(&CollectionKey::new(version_id).bytes())
        .await?
    {
        Some(definition) => decode(&definition).map(Some),
        None => Ok(None),
    }
}

/// Refuses a collection whose creates, updates and deletes note nothing: a view
/// or an embedded type, whose rows are not documents of their own, and a
/// `@dagless` collection, which keeps no commit history.
fn refuse_unnoted(version: &CollectionVersion) -> Result<()> {
    if version.query.is_some() || version.is_embedded_only {
        return Err(Error::NoDocuments(version.name.clone()));
    }
    version.require_history("a sync query")?;
    Ok(())
}
