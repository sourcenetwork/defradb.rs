//! Editing the tree outside any transaction, then committing the page.

use std::sync::Arc;

use datastore::{BasicTxn, NamespaceView};
use prolly::Tree;
use storage::keys::sync_query::{sync_query_log, sync_query_member_key, sync_query_tree_id};
use storage::stores::prolly_nodes::ProllyNodes;

use crate::database::DB;
use crate::owed::Worked;
use crate::sync_query::error::{Error, Result};
use crate::sync_query::id::TARGET;
use crate::sync_query::record::{Fill, RootRecord};
use crate::sync_query::registry::Registry;

use super::plan::YIELD_EVERY;
use super::{Edit, Plan, TreePage, Work};

/// Edits the tree outside any transaction: the nodes it writes wait in the
/// page's own node store until the apply stages them with the roots.
pub(crate) async fn prepare(db: &DB, mut plan: Plan) -> Result<Plan> {
    let tree_id = sync_query_tree_id(plan.collection, plan.query);
    let mut nodes = ProllyNodes::new(Arc::clone(db.store()), db.options().retry_options());
    match &mut plan.work {
        Work::Cleanup(cleanup) => {
            if cleanup.last {
                cleanup.publication = Some(nodes.publication(&tree_id, &[]));
            }
        }
        Work::Tree(page) => {
            let mut tree = Tree::from_root(
                page.base.root,
                TARGET.try_into().map_err(|_| {
                    Error::Database("a sync query tree's chunk target is zero".to_string())
                })?,
            );
            let mut budget = workers::Budget::new(YIELD_EVERY);
            for edit in &page.edits {
                budget.spend(1).await;
                match edit {
                    Edit::Put { key, value, .. } => {
                        tree.insert(&mut nodes, key.clone(), value.clone()).await?
                    }
                    Edit::Drop { key, .. } => tree.remove(&mut nodes, key).await?,
                    Edit::Keep { .. } => {}
                }
            }
            page.next = page.base.moved_to(tree.root());
            page.publication = Some(nodes.publication(&tree_id, &page.next.live()));
        }
    }
    Ok(plan)
}

/// Applies a prepared page in `txn`, which may run more than once.
pub(crate) async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<Error>> {
    let datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let (collection, query) = (plan.collection, plan.query);
    let mut registry = Registry::load(&systemstore, collection).await?;
    let removing = registry.query(query).map(|registered| registered.removing);
    let log = sync_query_log(collection, query);
    match (&plan.work, removing) {
        (Work::Cleanup(cleanup), Some(true)) => {
            for key in &cleanup.members {
                datastore.delete(key).await?;
            }
            if let Some((first, through)) = cleanup.log {
                datastore.truncate_log(&log, first..=through).await?;
            }
            if cleanup.last {
                let publication = cleanup.publication.as_ref().ok_or_else(|| {
                    Error::Database("a sync query cleanup page was applied unprepared".to_string())
                })?;
                publication.stage(&mut txn.rootstore()).await?;
                RootRecord::default()
                    .store(&datastore, collection, query)
                    .await?;
                Fill::finish(&datastore, collection, query).await?;
                registry
                    .queries
                    .retain(|registered| registered.short != query);
                registry.store(&systemstore, collection).await?;
            }
            Ok(Worked {
                progressed: true,
                full: !cleanup.last,
                ..Worked::default()
            })
        }
        (Work::Tree(page), Some(false)) => {
            apply_page(txn, &datastore, collection, query, page).await
        }
        // Registered or removed since the plan: the next plan sees it.
        _ => Ok(Worked {
            progressed: true,
            full: true,
            ..Worked::default()
        }),
    }
}

async fn apply_page(
    txn: &mut BasicTxn,
    datastore: &NamespaceView,
    collection: u32,
    query: u32,
    page: &TreePage,
) -> Result<Worked<Error>> {
    let raced = Worked {
        progressed: true,
        full: true,
        ..Worked::default()
    };
    if RootRecord::load(datastore, collection, query).await? != page.base {
        return Ok(raced);
    }
    if let Some(fill) = &page.fill {
        if Fill::load(datastore, collection, query).await? != Some(fill.read) {
            return Ok(raced);
        }
    }
    let publication = page
        .publication
        .as_ref()
        .ok_or_else(|| Error::Database("a sync query page was applied unprepared".to_string()))?;
    publication.stage(&mut txn.rootstore()).await?;
    page.next.store(datastore, collection, query).await?;
    let mut worked = Worked::default();
    for edit in &page.edits {
        match edit {
            Edit::Put { doc, key, .. } => {
                datastore
                    .set(&sync_query_member_key(collection, query, *doc), key)
                    .await?
            }
            Edit::Drop { doc, .. } => {
                datastore
                    .delete(&sync_query_member_key(collection, query, *doc))
                    .await?
            }
            Edit::Keep { .. } => {}
        }
        if page.fill.is_none() {
            worked.moved.push(edit.doc());
        }
    }
    let log = sync_query_log(collection, query);
    let carry = page
        .failed
        .iter()
        .map(|(doc, _)| *doc)
        .chain(page.skipped.iter().copied());
    for doc in carry {
        datastore
            .append(&log, &crate::owed::item_bytes(doc), None)
            .await?;
        worked.carried = true;
    }
    worked.failed = page
        .failed
        .iter()
        .map(|(doc, reason)| {
            (
                *doc,
                Error::Document {
                    doc: format!("with short id {doc}"),
                    reason: reason.clone(),
                },
            )
        })
        .collect();
    if let Some((first, through)) = page.log {
        datastore.truncate_log(&log, first..=through).await?;
    }
    if let Some(fill) = &page.fill {
        match fill.next {
            Some(next) => next.store(datastore, collection, query).await?,
            None => Fill::finish(datastore, collection, query).await?,
        }
    }
    // A log page that only carried its documents again made no progress:
    // another page now would read them back and fail the same way.
    let entries = page.log.map_or(0, |(first, through)| through - first + 1);
    let carried = (page.failed.len() + page.skipped.len()) as u64;
    worked.full = page.full;
    worked.progressed = page.fill.is_some() || !page.edits.is_empty() || carried < entries;
    Ok(worked)
}
