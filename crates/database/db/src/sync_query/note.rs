//! The note a write leaves for each sync query of its collection.

use datastore::NamespaceView;
use storage::corekv::OnCommit;
use storage::keys::sync_query::sync_query_log;
use storage::namespace::Namespace;

use super::kind::target;
use super::registry::Registry;
use crate::owed::Requests;

/// Where a write to a document notes it: the document's collection, and the
/// drain to ask once the write commits, when the caller has one.
#[derive(Clone, Copy)]
pub struct NoteTo<'a> {
    pub collection_root_id: u32,
    pub requests: Option<&'a Requests>,
}

/// Notes `doc_short_id` in the log of every sync query registered on the
/// collection, in the writer's transaction. `view` is any of the
/// transaction's views.
///
/// The registrations are read validated, so a registration that commits
/// before this write makes the write run again and note the new query too;
/// one that commits after it finds the write in its backfill. Each note is a
/// blind append, so writes to different documents never conflict over it.
pub(crate) async fn note(
    view: &NamespaceView,
    to: NoteTo<'_>,
    doc_short_id: u64,
) -> crate::Result<()> {
    let collection = to.collection_root_id;
    let systemstore = view.sibling(Namespace::Systemstore);
    let registry = Registry::load(&systemstore, collection)
        .await
        .map_err(crate::Error::from)?;
    let mut targets = Vec::new();
    let datastore = view.sibling(Namespace::Datastore);
    for query in registry.active() {
        datastore
            .append(
                &sync_query_log(collection, query.short),
                &crate::owed::item_bytes(doc_short_id),
                None,
            )
            .await?;
        targets.push(target(collection, query.short));
    }
    if let (Some(requests), false) = (to.requests, targets.is_empty()) {
        let requests = requests.clone();
        datastore
            .on_commit(OnCommit::Sync(Box::new(move || {
                for target in targets {
                    requests.request(target);
                }
            })))
            .await?;
    }
    Ok(())
}
