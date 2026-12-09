//! What a change of a collection's definition does to its sync queries.

use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::OnCommit;

use super::error::{Error, Result};
use super::filter::unfit_field;
use super::kind::target;
use super::record::{Fill, RootRecord};
use super::registry::Registry;
use crate::owed::Requests;

/// Refuses to make `new` its collection's active version while a registered
/// query filters on a field `new` lacks, or holds with a kind the filter's
/// values no longer fit: that covers dropping, renaming and retyping a
/// filtered field, and activating an older version without it. The caller
/// calls it only for a version the change makes active. The registrations
/// are read validated, so a registration that commits first makes the change
/// run again and see it.
pub(crate) async fn refuse_filtered_field_change(
    systemstore: &NamespaceView,
    new: &CollectionVersion,
) -> Result<()> {
    let registry = Registry::load(systemstore, new.resolved_root_id()).await?;
    for query in registry.active() {
        if let Some(field) = unfit_field(&query.filter, new) {
            return Err(Error::FieldInUse {
                field,
                query: query.id.clone(),
            });
        }
    }
    Ok(())
}

/// Starts every query of the collection `collection_root_id` backfilling
/// again, in the transaction that changes how its documents migrate to the
/// active version: a migration can change every document's fields without
/// changing its heads, so no write notes them. Each tree's record moves a
/// generation, so a page planned before the change does not apply, and the
/// commit asks for the drain.
pub(crate) async fn restart_backfills(
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    collection_root_id: u32,
    requests: Option<&Requests>,
) -> Result<()> {
    let registry = Registry::load(systemstore, collection_root_id).await?;
    let mut targets = Vec::new();
    for query in registry.active() {
        Fill::default()
            .store(datastore, collection_root_id, query.short)
            .await?;
        RootRecord::load(datastore, collection_root_id, query.short)
            .await?
            .advanced()
            .store(datastore, collection_root_id, query.short)
            .await?;
        targets.push(target(collection_root_id, query.short));
    }
    if let (Some(requests), false) = (requests, targets.is_empty()) {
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

/// Removes every query of the collection `collection_root_id`, in the
/// transaction that deletes the collection's last version: the drain then
/// drops their trees as it does for a removed query, and they count toward
/// the caps until it has.
pub(crate) async fn forget_collection(
    systemstore: &NamespaceView,
    collection_root_id: u32,
    requests: Option<&Requests>,
) -> Result<()> {
    let mut registry = Registry::load(systemstore, collection_root_id).await?;
    let targets: Vec<_> = registry
        .queries
        .iter_mut()
        .filter(|query| !query.removing)
        .map(|query| {
            query.removing = true;
            target(collection_root_id, query.short)
        })
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    registry.store(systemstore, collection_root_id).await?;
    if let Some(requests) = requests {
        let requests = requests.clone();
        systemstore
            .on_commit(OnCommit::Sync(Box::new(move || {
                for target in targets {
                    requests.request(target);
                }
            })))
            .await?;
    }
    Ok(())
}
