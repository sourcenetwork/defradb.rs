//! The indexes a collection lists, as Go's `Collection.ListIndexes` returns
//! them: each with the state of the action that builds it.

use datastore::NamespaceView;
use defra_core::{ActionExecution, ActionStatus};
use rapidhash::RapidHashMap;
use schema::{CollectionVersion, FieldKind, IndexDescription, ScalarKind};

use crate::index::vector::index::VectorIndex;

/// The indexes of `version` with their build state from `actions`, less the
/// index the node adds for each primary relation on its own. An index
/// without an action record is complete.
pub fn index_listing(
    version: &CollectionVersion,
    actions: &RapidHashMap<u32, ActionExecution>,
) -> Vec<(IndexDescription, ActionExecution)> {
    let mut listed: Vec<_> = version
        .indexes
        .iter()
        .filter(|index| !is_hidden_relation_index(version, index))
        .map(|index| {
            let execution = actions
                .get(&index.id)
                .cloned()
                .unwrap_or_else(|| completed(version, index.id));
            // A legacy index stored without a DiskANN block runs with 100:
            // list the block it runs with, not the empty one.
            (index.clone().with_diskann_resolved(), execution)
        })
        .collect();
    listed.extend(version.fulltext_indexes.iter().map(|fulltext| {
        let index = crate::index::fulltext_index_description(fulltext);
        let execution = actions
            .get(&index.id)
            .cloned()
            .unwrap_or_else(|| completed(version, index.id));
        (index, execution)
    }));
    listed
}

/// Sets `Pending` in `actions` for each deferred vector index of `version`:
/// the pending writes stored for it, as `datastore` sees them, by a scan that
/// validates nothing. An index without an action record gets a complete one.
pub(crate) async fn report_pending(
    datastore: &NamespaceView,
    version: &CollectionVersion,
    actions: &mut RapidHashMap<u32, ActionExecution>,
) -> crate::Result<()> {
    for index in &version.indexes {
        if !index
            .vector()
            .is_some_and(|vector| vector.maintenance.is_deferred())
        {
            continue;
        }
        let vector = VectorIndex::try_new(version.resolved_root_id(), index.clone())?;
        let mut view = datastore.clone();
        let pending = vector.stored_pending(&mut view).await?;
        actions
            .entry(index.id)
            .or_insert_with(|| completed(version, index.id))
            .pending = pending;
    }
    Ok(())
}

/// The state of an index with no action record: built.
fn completed(version: &CollectionVersion, index_id: u32) -> ActionExecution {
    ActionExecution {
        collection_id: version.collection_id.clone(),
        subject: index_id.to_string(),
        status: ActionStatus::COMPLETED,
        ..Default::default()
    }
}

/// Whether `index` is the one the node adds for a primary relation's
/// `_<name>ID` field, which Go does not list.
pub(crate) fn is_hidden_relation_index(
    version: &CollectionVersion,
    index: &IndexDescription,
) -> bool {
    let [field] = index.fields.as_slice() else {
        return false;
    };
    if index.unique {
        return false;
    }
    let Some(relation) = field
        .name
        .strip_prefix('_')
        .and_then(|name| name.strip_suffix("ID"))
    else {
        return false;
    };
    index.name == format!("{}__{relation}ID_ASC", version.name)
        && version.fields.iter().any(|candidate| {
            candidate.name == field.name
                && candidate.relation_name.is_some()
                && candidate.is_primary
                && matches!(candidate.kind, FieldKind::Scalar(ScalarKind::DocID))
        })
}
