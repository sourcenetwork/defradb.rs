//! An old ordered definition can point at the joined object, with null
//! entries even for populated references. Its spelling is the durable marker
//! for a bounded clear. The last page changes it and starts a *fresh* strict
//! backfill together. A normal reindex alone would pick a deterministic winner
//! for two live owners instead of reporting the failed unique build.

use std::sync::Arc;

use async_trait::async_trait;
use datastore::{BasicTxn, NamespaceView};
use defra_core::{Action, ActionStatus};
use schema::{CollectionVersion, FieldDescription, IndexDescription};
use storage::corekv::Key;
use storage::keys::systemstore::CollectionKey;

use super::manager::IndexType;
use super::ordered::{local_object, resolve_declared_fields};
use super::pages::{Page, PAGE_ITEMS};
use crate::collection::loader::load_collection_from_systemstore;
use crate::collection::IndexStatuses;
use crate::database::action::{stage_action_failure, stage_action_start};
use crate::txn::DbTxn;
use crate::{Error, Result, DB};

fn needs_repair(fields: &[FieldDescription], index: &IndexDescription) -> bool {
    index.is_ordered()
        && index.fields.iter().any(|column| {
            fields
                .iter()
                .any(|field| field.name == column.name && local_object(field))
        })
}

/// A primary object with missing or invalid ID metadata must remain droppable.
async fn restart(
    store: &NamespaceView,
    collection_id: &str,
    fields: &[FieldDescription],
    index: &mut IndexDescription,
) -> Result<ActionStatus> {
    let subject = index.id.to_string();
    let mut columns = index.fields.clone();
    let action = Action::BACKFILL_INDEX;
    if let Err(error) = resolve_declared_fields(fields, &mut columns) {
        stage_action_failure(store, collection_id, action, &subject, &error.to_string()).await?;
        return Ok(ActionStatus::ERRORED);
    }
    index.fields = columns;
    stage_action_start(store, collection_id, action, &subject).await?;
    Ok(ActionStatus::IN_PROGRESS)
}

impl DB {
    /// Only a candidate starts a write transaction. Each page rechecks the
    /// stored definition and action. Publish the last committed snapshot.
    pub(crate) async fn repair_relation_indexes(
        &self,
        name: &str,
        schema: &mut CollectionVersion,
        statuses: &mut IndexStatuses,
    ) -> Result<()> {
        let mut repaired = None;
        for index in &schema.indexes {
            if !statuses.rebuilds(index) || !needs_repair(&schema.fields, index) {
                continue;
            }
            let mut size = PAGE_ITEMS;
            let page = RepairPage {
                name: Arc::from(name),
                id: index.id,
            };
            loop {
                if let Some(updated) = self.run_page(page.clone(), &mut size).await? {
                    repaired = Some(updated);
                    break;
                }
            }
        }
        if let Some(updated) = repaired {
            (*schema, *statuses) = updated;
        }
        Ok(())
    }

    /// An inactive version can still have an old definition. Activation
    /// already owes a complete clear and rebuild; also require a strict
    /// backfill so duplicates cannot be settled as merge conflicts.
    pub(crate) async fn repair_activated_indexes(
        self: &Arc<Self>,
        txn: &DbTxn,
        name: &str,
        schema: &mut CollectionVersion,
    ) -> Result<Vec<(u32, Option<ActionStatus>)>> {
        let mut changes = Vec::new();
        for index in &mut schema.indexes {
            if !needs_repair(&schema.fields, index) {
                continue;
            }
            let status = restart(
                &txn.systemstore()?,
                &schema.collection_id,
                &schema.fields,
                index,
            )
            .await?;
            if status == ActionStatus::IN_PROGRESS {
                self.backfill_on_commit(txn, name, &schema.collection_id, index.clone())?;
            }
            changes.push((index.id, Some(status)));
        }
        Ok(changes)
    }
}

#[derive(Clone)]
struct RepairPage {
    name: Arc<str>,
    id: u32,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for RepairPage {
    type Output = Option<(CollectionVersion, IndexStatuses)>;

    async fn run(&mut self, txn: &mut BasicTxn, size: usize) -> Result<Self::Output> {
        let store = txn.systemstore();
        let collection = load_collection_from_systemstore(&store, &self.name)
            .await?
            .ok_or_else(|| Error::CollectionNotFound(self.name.to_string()))?;
        let mut schema = collection.schema().clone();
        if let Some(index) = schema.indexes.iter_mut().find(|index| {
            index.id == self.id
                && collection.rebuilt_indexes().iter().any(|i| i.id == self.id)
                && needs_repair(&schema.fields, index)
        }) {
            let status = restart(&store, &schema.collection_id, &schema.fields, index).await?;
            if status == ActionStatus::IN_PROGRESS {
                let root = collection.resolved_root_id();
                let mut data = txn.datastore();
                let old = IndexType::try_new(root, index.clone())?;
                if old.remove_page(&mut data, None, size).await?.0 == size
                    || super::deferred::remove_page(&data, root, self.id, None, size, None)
                        .await?
                        .0
                        == size
                {
                    // The action hides the partial clear; the old spelling tells
                    // the next open to continue at the first surviving key.
                    return Ok(None);
                }
                let bytes = serde_json::to_vec(&schema).map_err(|error| {
                    Error::collection_schema_json(
                        format!("failed to serialize '{}'", self.name),
                        error,
                    )
                })?;
                store
                    .set(&CollectionKey::new(&schema.version_id).bytes(), &bytes)
                    .await?;
            }
        }
        let statuses = IndexStatuses::load_for(&store, &schema).await?;
        Ok(Some((schema, statuses)))
    }
}
