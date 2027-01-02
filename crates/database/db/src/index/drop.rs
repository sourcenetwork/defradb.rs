//! Dropping an index: one commit takes the index out of the definition,
//! retires its id, deletes its backfill record and writes a `DROP_INDEX`
//! record; the entries
//! are then deleted a page at a time. Nothing adds an entry once that commit
//! lands, because every writer and every backfill page reads the definition
//! it maintains the index for, so the pages need no guard. The drop record
//! carries the dropped description and the last key deleted, so a restart
//! finishes the drop. `proofs/tla/IndexDropBackfill.tla` models a drop
//! against a running backfill.

use std::sync::Arc;

use acp::nac::NodePermission;
use async_trait::async_trait;
use defra_core::{Action, RequestContext};
use schema::IndexDescription;
use serde::{Deserialize, Serialize};
use storage::corekv::{
    Key, OnCommit, RetryAttemptError, RetryAttemptFn, RetryAttemptFuture, RetryAttemptValue,
    RetryTxn, Store,
};
use storage::keys::systemstore::{ActionProgressKey, CollectionKey, CollectionNameKey};

use crate::collection::loader::load_collection_from_systemstore_query;
use crate::collection::Collection;
use crate::database::action::{
    action_executions, delete_action_record, stage_action_failure, ActionExecutionLease,
};
use crate::database::spawn::spawn_reported;
use crate::error::{Error, Result};
use crate::index::manager::{retire_index_id, IndexType};
use crate::index::pages::{Page, PAGE_ITEMS};
use crate::txn::DbTxn;
use crate::DB;

/// What an unfinished drop resumes from: the dropped index and the last key
/// a committed page deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DropProgress {
    pub(super) collection_short_id: u32,
    pub(super) index: IndexDescription,
    after: Option<Vec<u8>>,
}

impl DropProgress {
    /// A drop of `index`, from the collection with `collection_short_id`,
    /// that has deleted every entry up to `after`.
    pub fn new(collection_short_id: u32, index: IndexDescription, after: Option<Vec<u8>>) -> Self {
        Self {
            collection_short_id,
            index,
            after,
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(self)
            .map_err(|error| Error::Other(format!("failed to encode index drop progress: {error}")))
    }

    /// The inverse of [`Self::encode`]; `None` for a record of another shape.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

/// A drop whose definition change committed, with its entries still to go.
pub(super) struct DroppedIndex {
    pub(super) lease: ActionExecutionLease,
    pub(super) collection_id: String,
    pub(super) progress: DropProgress,
}

impl DB {
    /// Drop the index `index_name` from `collection_name` and delete its
    /// entries. The entries are deleted by a job of its own, so a caller that
    /// stops waiting does not leave them behind. Once the index is out of the
    /// definition the drop succeeds, even if deleting its entries fails.
    pub async fn drop_index(
        self: &Arc<Self>,
        collection_name: &str,
        index_name: &str,
    ) -> Result<()> {
        self.drop_index_inner(None, collection_name, index_name)
            .await
    }

    pub(super) async fn drop_index_with_context(
        self: &Arc<Self>,
        context: &RequestContext,
        collection_name: &str,
        index_name: &str,
    ) -> Result<()> {
        self.drop_index_inner(Some(context), collection_name, index_name)
            .await
    }

    async fn drop_index_inner(
        self: &Arc<Self>,
        context: Option<&RequestContext>,
        collection_name: &str,
        index_name: &str,
    ) -> Result<()> {
        let attempt = DropIndexAttempt {
            db: Arc::clone(self),
            collection_name: collection_name.to_string(),
            index_name: index_name.to_string(),
            context: context.cloned(),
        };
        let dropped = match self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
        {
            Ok(value) => *value
                .downcast::<DroppedIndex>()
                .map_err(|_| Error::Other("invalid index drop result".into()))?,
            Err(error) => {
                return Err(match error.downcast_abort::<Error>() {
                    Ok(error) => error,
                    Err(error) => Error::Storage(error.into_storage()),
                })
            }
        };
        self.evict_index_caches(
            dropped.progress.collection_short_id,
            dropped.progress.index.id,
        );
        self.publish_started_action(&dropped.lease);
        let db = Arc::clone(self);
        // The drop stands once its commit lands: a failed removal is logged
        // and kept on the drop record, which the next start finishes.
        let _ = spawn_reported(self.pool(), "db::index_drop", async move {
            db.remove_dropped_entries(dropped.lease, dropped.collection_id, dropped.progress)
                .await
        })
        .await;
        Ok(())
    }

    /// Take the index out of the definition this attempt reads, delete its
    /// backfill record and write the drop record, all in `txn`, whose commit
    /// publishes the new definition to the collection cache before it
    /// returns, so a create right after the drop works from it.
    pub(super) async fn stage_index_drop(
        &self,
        txn: &DbTxn,
        collection_name: &str,
        index_name: &str,
    ) -> Result<DroppedIndex> {
        self.stage_index_drop_inner(txn, None, collection_name, index_name)
            .await
    }

    async fn stage_index_drop_inner(
        &self,
        txn: &DbTxn,
        context: Option<&RequestContext>,
        collection_name: &str,
        index_name: &str,
    ) -> Result<DroppedIndex> {
        let systemstore = txn.systemstore()?;
        let loaded = load_collection_from_systemstore_query(&systemstore, collection_name)
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        if let Some(context) = context {
            self.check_collection_or_node_permissions_in_txn(
                context,
                txn.acpstore()?,
                loaded.as_ref().map(|col| col.collection_id()),
                &[NodePermission::CollectionGet, NodePermission::IndexDelete],
            )
            .await?;
        }
        let collection =
            loaded.ok_or_else(|| Error::CollectionNotFound(collection_name.to_string()))?;
        crate::chunk::ensure_admin_changeable(collection.schema())?;
        let mut schema = collection.schema().clone();
        let index = match schema
            .indexes
            .iter()
            .position(|index| index.name == index_name)
        {
            Some(position) => schema.indexes.remove(position),
            None => {
                let position = schema
                    .fulltext_indexes
                    .iter()
                    .position(|fulltext| {
                        crate::index::fulltext_index_name(&fulltext.field_name) == index_name
                    })
                    .ok_or_else(|| Error::IndexNotFound {
                        collection: collection_name.to_string(),
                        index: index_name.to_string(),
                    })?;
                let fulltext = schema.fulltext_indexes.remove(position);
                crate::index::fulltext_index_description(&fulltext)
            }
        };
        let index_id = index.id;
        retire_index_id(&txn.datastore()?, schema.resolved_root_id(), index.id).await?;
        let data = serde_json::to_vec(&schema).map_err(|error| {
            Error::collection_schema_json(
                format!("failed to serialize schema for collection '{collection_name}'"),
                error,
            )
        })?;
        systemstore
            .set(&CollectionKey::new(&schema.version_id).bytes(), &data)
            .await?;
        systemstore
            .set(
                &CollectionNameKey::new(collection_name).bytes(),
                schema.version_id.as_bytes(),
            )
            .await?;

        let collection_id = collection.collection_id().to_string();
        let subject = index.id.to_string();
        delete_action_record(
            &systemstore,
            &collection_id,
            Action::BACKFILL_INDEX,
            &subject,
        )
        .await?;
        let lease = self
            .stage_action(&systemstore, &collection_id, Action::DROP_INDEX, &subject)
            .await?;
        let progress = DropProgress {
            collection_short_id: schema.resolved_root_id(),
            index,
            after: None,
        };
        systemstore
            .set(
                &ActionProgressKey::new(&collection_id, Action::DROP_INDEX, &subject).bytes(),
                &progress.encode()?,
            )
            .await?;

        let cached = Collection::load_index_actions(schema, &systemstore).await?;
        let cache = Arc::clone(&self.collections);
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            cache.publish(cached, &[(index_id, None)]);
        })))?;
        Ok(DroppedIndex {
            lease,
            collection_id,
            progress,
        })
    }

    /// Delete the dropped index's entries a page at a time, then its drop
    /// record. A failure stays on the record with the progress kept, so the
    /// next start picks the drop up again.
    pub(super) async fn remove_dropped_entries(
        &self,
        lease: ActionExecutionLease,
        collection_id: String,
        mut progress: DropProgress,
    ) -> Result<()> {
        let mut size = PAGE_ITEMS;
        loop {
            let page = DropPage {
                collection_id: collection_id.clone(),
                progress: progress.clone(),
            };
            match self.run_page(page, &mut size).await {
                Ok(DropPageOutput { after, exhausted }) => {
                    if after.is_some() {
                        progress.after = after;
                    }
                    if exhausted {
                        break;
                    }
                }
                Err(error) => {
                    let reason = error.to_string();
                    tracing::error!(
                        collection_id = %collection_id,
                        index_id = progress.index.id,
                        %error,
                        "index drop failed"
                    );
                    let txn = self.new_txn(false).await?;
                    let systemstore = txn.systemstore()?;
                    stage_action_failure(
                        &systemstore,
                        lease.collection_id(),
                        lease.action(),
                        lease.subject(),
                        &reason,
                    )
                    .await?;
                    drop(systemstore);
                    txn.commit().await?;
                    self.publish_failed_action(&lease, &reason);
                    return Err(error);
                }
            }
        }
        self.complete_action(lease).await
    }

    /// Finish every drop a restart or a failure left unfinished, before the
    /// database takes any write.
    pub(crate) async fn resume_index_drops(&self) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let mut pending = Vec::new();
        {
            let systemstore = txn.systemstore()?;
            for execution in action_executions(&systemstore).await? {
                if execution.action != Action::DROP_INDEX {
                    continue;
                }
                let progress = systemstore
                    .get(
                        &ActionProgressKey::new(
                            &execution.collection_id,
                            execution.action,
                            &execution.subject,
                        )
                        .bytes(),
                    )
                    .await
                    .map_err(Error::from)?
                    .and_then(|value| DropProgress::decode(&value));
                pending.push((execution, progress));
            }
        }
        txn.discard()?;

        for (execution, progress) in pending {
            let Some(progress) = progress else {
                tracing::warn!(
                    collection_id = %execution.collection_id,
                    index = %execution.subject,
                    "clearing an index drop with no progress to resume from"
                );
                self.clear_action(
                    &execution.collection_id,
                    execution.action,
                    &execution.subject,
                )
                .await?;
                continue;
            };
            let lease = self.resume_action(
                &execution.collection_id,
                execution.action,
                &execution.subject,
            )?;
            tracing::info!(
                collection_id = %execution.collection_id,
                index_id = progress.index.id,
                "resuming index drop"
            );
            // The failure is on the drop record and the next start retries
            // it, so it does not keep the database from opening.
            let _ = self
                .remove_dropped_entries(lease, execution.collection_id, progress)
                .await;
        }
        Ok(())
    }
}

/// One attempt of [`DB::drop_index`]'s definition change.
struct DropIndexAttempt {
    db: Arc<DB>,
    collection_name: String,
    index_name: String,
    context: Option<RequestContext>,
}

impl RetryAttemptFn for DropIndexAttempt {
    fn run<'a>(&'a mut self, retry: &'a mut dyn RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            let io = retry.begin_attempt_io()?;
            let txn = self
                .db
                .new_db_txn(datastore::BasicTxn::from_retry_attempt_io(
                    io,
                    0,
                    self.db.crdts().clone(),
                ));
            let dropped = self
                .db
                .stage_index_drop_inner(
                    &txn,
                    self.context.as_ref(),
                    &self.collection_name,
                    &self.index_name,
                )
                .await
                .map_err(|error| RetryAttemptError::Abort(Box::new(error)))?;
            let (io, callbacks) = txn
                .into_retry_attempt()
                .map_err(crate::error::retry_io_error)?;
            retry.finish_attempt_io(io, callbacks)?;
            Ok(Box::new(dropped) as RetryAttemptValue)
        })
    }
}

/// One page of a drop: the entries after `progress.after`.
struct DropPage {
    pub(super) collection_id: String,
    pub(super) progress: DropProgress,
}

struct DropPageOutput {
    after: Option<Vec<u8>>,
    exhausted: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for DropPage {
    type Output = DropPageOutput;

    async fn run(&mut self, txn: &mut datastore::BasicTxn, size: usize) -> Result<DropPageOutput> {
        let index = IndexType::try_new(
            self.progress.collection_short_id,
            self.progress.index.clone(),
        )?;
        let (short_id, index_id) = (self.progress.collection_short_id, self.progress.index.id);
        let after = self.progress.after.as_deref();
        let past = after
            .is_some_and(|after| crate::index::deferred::past_entries(short_id, index_id, after));
        let (mut removed, mut last) = (0, None);
        if !past {
            (removed, last) = match &index {
                IndexType::Vector(vector) => {
                    vector.drop_page(&mut txn.datastore(), after, size).await?
                }
                _ => index.remove_page(&mut txn.datastore(), after, size).await?,
            };
        }
        // A deferred index's position records and log go once its entries are gone.
        if removed < size {
            (removed, last) = crate::index::deferred::remove_page(
                &txn.datastore(),
                short_id,
                index_id,
                after.filter(|_| past),
                size,
                None,
            )
            .await?;
        }
        if last.is_some() {
            let progress = DropProgress {
                after: last.clone(),
                ..self.progress.clone()
            };
            txn.systemstore()
                .set(
                    &ActionProgressKey::new(
                        &self.collection_id,
                        Action::DROP_INDEX,
                        self.progress.index.id.to_string(),
                    )
                    .bytes(),
                    &progress.encode()?,
                )
                .await
                .map_err(Error::from)?;
        }
        Ok(DropPageOutput {
            after: last,
            exhausted: removed < size,
        })
    }
}
