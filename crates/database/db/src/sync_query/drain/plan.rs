//! Planning a page on one snapshot: the backfill, the log or a removed
//! query's cleanup.

use std::borrow::Cow;

use datastore::NamespaceView;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Store};
use storage::keys::doc_id_index::decode_doc_short_id_prefix;
use storage::keys::sync_query::{sync_query_log, sync_query_member_prefix};

use crate::collection::Collection;
use crate::database::DB;
use crate::index::manager::LiveDocs;
use crate::owed::{first_page, PageSize};
use crate::sync_query::api::active_version;
use crate::sync_query::error::{Error, Result};
use crate::sync_query::record::{Fill, RootRecord};
use crate::sync_query::registry::Registry;

use super::resolve::{resolve, Matcher};
use super::{Cleanup, FillStep, Plan, TreePage, Views, Work};

/// How many documents a page reads before it lets the core's other tasks run.
const YIELD_EVERY: u32 = 256;

/// Plans the next page of `query` on the collection `root_id`, or `None`
/// when nothing is owed. `collection` is the collection's active version,
/// which only a removed query's cleanup does without. Reads one snapshot;
/// the apply validates what it decided on.
pub(crate) async fn plan<S>(
    db: &DB<S>,
    collection: Option<&Collection>,
    root_id: u32,
    query: u32,
    size: PageSize,
    skip: &RapidHashSet<u64>,
) -> Result<Option<Plan>>
where
    S: Store + 'static,
{
    let snapshot = db.new_txn(true).await?;
    let planned = async {
        let views = Views {
            datastore: snapshot.datastore()?,
            systemstore: snapshot.systemstore()?,
            headstore: snapshot.headstore()?,
        };
        plan_on(db, &views, collection, root_id, query, size, skip).await
    }
    .await;
    let _ = snapshot.discard();
    planned
}

async fn plan_on<S>(
    db: &DB<S>,
    views: &Views,
    collection: Option<&Collection>,
    root_id: u32,
    query: u32,
    size: PageSize,
    skip: &RapidHashSet<u64>,
) -> Result<Option<Plan>>
where
    S: Store + 'static,
{
    let registry = Registry::load(&views.systemstore, root_id).await?;
    let Some(registered) = registry.query(query) else {
        return Ok(None);
    };
    let log = sync_query_log(root_id, query);
    let entries = first_page(&views.datastore, &log, size.entries()).await?;
    let span = entries.first().zip(entries.last()).map(|(a, b)| (a.0, b.0));
    if registered.removing {
        let members = member_page(&views.datastore, root_id, query, size.entries()).await?;
        let last = members.len() < size.entries() && entries.len() < size.entries();
        return Ok(Some(Plan {
            collection: root_id,
            query,
            work: Work::Cleanup(Cleanup {
                members,
                log: span,
                last,
                publication: None,
            }),
        }));
    }
    let Some(cached) = collection else {
        return Ok(None);
    };
    let Some(collection) = in_snapshot(views, cached).await? else {
        return Ok(None);
    };
    let collection = &collection;
    let matcher = Matcher::new(&registered.filter);
    let base = RootRecord::load(&views.datastore, root_id, query).await?;
    let mut page = TreePage {
        next: base.clone(),
        base,
        edits: Vec::new(),
        failed: Vec::new(),
        skipped: Vec::new(),
        log: None,
        fill: None,
        full: false,
        publication: None,
    };
    let docs = match Fill::load(&views.datastore, root_id, query).await? {
        Some(read) => {
            let fence = match read.fence {
                Some(fence) => fence,
                None => db.reserve_doc_short_id_fence().await?,
            };
            let docs = fill_page(
                &views.datastore,
                collection,
                read.after,
                fence,
                size.entries(),
            )
            .await?;
            page.full = docs.len() == size.entries();
            let next = (docs.len() == size.entries()).then(|| Fill {
                fence: Some(fence),
                after: docs.last().copied().or(read.after),
            });
            page.fill = Some(FillStep { read, next });
            docs
        }
        None => {
            if entries.is_empty() {
                return Ok(None);
            }
            page.log = span;
            page.full = entries.len() >= size.entries();
            let mut docs: Vec<u64> = entries.into_iter().map(|(_, doc)| doc).collect();
            docs.sort_unstable();
            docs.dedup();
            docs
        }
    };
    let mut live = LiveDocs::new(
        collection,
        &views.datastore,
        &views.systemstore,
        Some(db.lens_store()),
    );
    let mut budget = workers::Budget::new(YIELD_EVERY);
    for doc in docs {
        budget.spend(1).await;
        if page.fill.is_none() && skip.contains(&doc) {
            page.skipped.push(doc);
            continue;
        }
        match resolve(views, &mut live, &matcher, root_id, query, doc).await {
            Ok(edit) => page.edits.push(edit),
            Err(Error::Storage(source)) => return Err(Error::Storage(source)),
            Err(error) => page.failed.push((doc, error.to_string())),
        }
    }
    Ok(Some(Plan {
        collection: root_id,
        query,
        work: Work::Tree(Box::new(page)),
    }))
}

/// Up to `size` short IDs of the collection's stored documents above `after`
/// and below `fence`, in order.
async fn fill_page(
    datastore: &NamespaceView,
    collection: &Collection,
    after: Option<u64>,
    fence: u64,
    size: usize,
) -> Result<Vec<u64>> {
    let prefix = collection.collection_key_prefix();
    let mut start = prefix.clone();
    if let Some(after) = after {
        start.extend_from_slice(&storage::keys::doc_id_index::encode_doc_short_id(after));
        start.push(0);
    }
    let mut end = prefix.clone();
    end.extend_from_slice(&storage::keys::doc_id_index::encode_doc_short_id(fence));
    let options = IterOptions::new()
        .with_prefix(prefix.clone())
        .with_start(start)
        .with_end(end)
        .with_keys_only(true);
    let mut iter = datastore.iterator(options).await?;
    let mut docs = Vec::new();
    let read = async {
        while docs.len() < size {
            let Some(pair) = iter.next().await? else {
                break;
            };
            let (_, doc) = decode_doc_short_id_prefix(&pair.key[prefix.len()..])?;
            if docs.last() != Some(&doc) {
                docs.push(doc);
            }
        }
        Ok::<_, Error>(())
    };
    let read = read.await;
    iter.close().await?;
    read.map(|()| docs)
}

/// Up to `size` keys of the query's member index.
async fn member_page(
    datastore: &NamespaceView,
    collection: u32,
    query: u32,
    size: usize,
) -> Result<Vec<Vec<u8>>> {
    let options = IterOptions::new()
        .with_prefix(sync_query_member_prefix(collection, query))
        .with_keys_only(true);
    let mut iter = datastore.iterator(options).await?;
    let mut keys = Vec::new();
    let read = async {
        while keys.len() < size {
            let Some(pair) = iter.next().await? else {
                break;
            };
            keys.push(pair.key.to_vec());
        }
        Ok::<_, Error>(())
    };
    let read = read.await;
    iter.close().await?;
    read.map(|()| keys)
}

/// The collection's active version as `views`' snapshot holds it: the cached
/// one when they agree, otherwise the snapshot's, so a page never pairs a
/// version change's restart with the version before it. `None` when the
/// snapshot has no active version of the collection.
async fn in_snapshot<'c>(
    views: &Views,
    cached: &'c Collection,
) -> Result<Option<Cow<'c, Collection>>> {
    let Some(mut version) = active_version(&views.systemstore, cached.name()).await? else {
        return Ok(None);
    };
    if version.collection_id != cached.collection_id() {
        return Ok(None);
    }
    if version.version_id == cached.version_id() {
        return Ok(Some(Cow::Borrowed(cached)));
    }
    crate::collection::populate_collection_root_id(&views.systemstore, &mut version)
        .await
        .map_err(|error| Error::Database(error.to_string()))?;
    Collection::load_index_actions(version, &views.systemstore)
        .await
        .map(|collection| Some(Cow::Owned(collection)))
        .map_err(|error| Error::Database(error.to_string()))
}
