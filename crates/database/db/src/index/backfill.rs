//! The batched index backfill and its recovery after a restart.
//!
//! Documents below the fence are walked in short id order, a bounded number
//! per transaction, each one observed as well as scanned so a batch that
//! indexed a value the document no longer has aborts and runs again. A
//! document stored at an older schema version with a transform on its path
//! is migrated and persisted, with every index, before it is indexed, the
//! way a read would materialize it. The last short id a batch indexed
//! commits with it under the action's progress key, so a restart resumes
//! after the last durable batch. No guard is held: writers keep the index
//! current for their own documents from the moment the definition commits.

use rapidhash::RapidHashMap;
use std::sync::Arc;

use async_trait::async_trait;
use datastore::NamespaceView;
use defra_core::{Action, ActionExecution, ActionStatus};
use document::Document;
use lens::{TargetedHistoryLink, TransformStore};
use schema::IndexDescription;
use storage::corekv::{Key, Store};
use storage::keys::systemstore::ActionProgressKey;

use crate::collection::Collection;
#[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
use crate::database::action::index_action_executions;
use crate::database::action::{action_executions, ActionExecutionLease};
use crate::database::spawn::spawn_task;
use crate::definition::lens::build_collection_history;
use crate::definition::loader::get_collections_by_collection_id;
use crate::definition::migration::helpers::{
    cache_migrated_document_with_indexes, migrate_to_active, ToActive,
};
use crate::error::{Error, Result};
use crate::index::manager::DocumentSource;
use crate::index::pages::{Page, PAGE_ITEMS};
use crate::index::settle::{FailBackfillAttempt, FinishIndexAttempt};
use crate::index::{BatchIndexResult, IndexManager};
use crate::{BackfillSource, DB};

type History = RapidHashMap<String, TargetedHistoryLink>;

/// Documents per backfill transaction at most (`PAGE_ITEMS`).
pub const BACKFILL_BATCH_DOCS: usize = PAGE_ITEMS;

/// What a backfill needs to know to run or resume.
#[derive(Debug, Clone)]
pub struct BackfillPlan {
    collection_name: String,
    collection_id: String,
    index_id: u32,
    index_name: String,
    fence: u64,
    last: u64,
}

impl BackfillPlan {
    pub(crate) fn new(
        collection_name: &str,
        collection_id: &str,
        index: &IndexDescription,
        fence: u64,
        last: u64,
    ) -> Self {
        Self {
            collection_name: collection_name.to_string(),
            collection_id: collection_id.to_string(),
            index_id: index.id,
            index_name: index.name.clone(),
            fence,
            last,
        }
    }

    pub(super) fn collection_name(&self) -> &str {
        &self.collection_name
    }

    pub(super) fn collection_id(&self) -> &str {
        &self.collection_id
    }

    pub(super) fn index_id(&self) -> u32 {
        self.index_id
    }

    pub(super) fn index_name(&self) -> &str {
        &self.index_name
    }

    pub(crate) fn progress_key(&self) -> ActionProgressKey {
        ActionProgressKey::new(
            &self.collection_id,
            Action::BACKFILL_INDEX,
            self.index_id.to_string(),
        )
    }
}

/// The progress record: the fence, then the last short id indexed (0 before
/// the first batch commits).
pub fn encode_progress(fence: u64, last: u64) -> [u8; 16] {
    let mut value = [0u8; 16];
    value[..8].copy_from_slice(&fence.to_be_bytes());
    value[8..].copy_from_slice(&last.to_be_bytes());
    value
}

/// The inverse of [`encode_progress`]; `None` for a record of another shape.
pub fn decode_progress(bytes: &[u8]) -> Option<(u64, u64)> {
    let fence = bytes.get(..8)?.try_into().ok()?;
    let last = bytes.get(8..)?.try_into().ok()?;
    Some((u64::from_be_bytes(fence), u64::from_be_bytes(last)))
}

impl DB {
    /// Run `plan` to the end and settle its action either way. The commit
    /// that settles it publishes the index's new state to the collection
    /// cache before it returns, so the planner uses a built index from then
    /// on and writers stop maintaining a failed one.
    pub(crate) async fn backfill_index(
        &self,
        lease: ActionExecutionLease,
        plan: BackfillPlan,
    ) -> Result<()> {
        match self.backfill_batches(&plan, &lease).await {
            Ok(indexed) => {
                tracing::info!(
                    collection_id = %plan.collection_id,
                    index_id = plan.index_id,
                    indexed,
                    "index backfill completed"
                );
            }
            // Stopped by the close: the action stays in progress, as after a
            // crash, and the next open resumes it from its watermark.
            Err(Error::DatabaseClosed) => {
                tracing::info!(
                    collection_id = %plan.collection_id,
                    index_id = plan.index_id,
                    "index backfill stopped by the database closing"
                );
                return Ok(());
            }
            Err(error) => {
                let reason = error.to_string();
                if self.record_backfill_failure(&plan, &reason, &lease).await? {
                    tracing::error!(
                        collection_id = %plan.collection_id,
                        index_id = plan.index_id,
                        %error,
                        "index backfill failed"
                    );
                } else {
                    tracing::info!(
                        collection_id = %plan.collection_id,
                        index_id = plan.index_id,
                        "index dropped during its backfill"
                    );
                }
            }
        }
        Ok(())
    }

    /// Write a backfill's failure on its record, unless its index is gone.
    /// The drop deletes the record in the commit that removes the index, so
    /// a failure written after it would show a failed backfill for an index
    /// that no longer exists. The definition is read in the same transaction
    /// as the write, so a drop committing first makes the attempt run again.
    async fn record_backfill_failure(
        &self,
        plan: &BackfillPlan,
        reason: &str,
        lease: &ActionExecutionLease,
    ) -> Result<bool> {
        let attempt = FailBackfillAttempt {
            plan: plan.clone(),
            reason: reason.to_string(),
            crdts: self.crdts().clone(),
            cache: Arc::clone(&self.collections),
            event_bus: self.event_bus().cloned(),
            execution: ActionExecution {
                collection_id: lease.collection_id().to_string(),
                action: lease.action(),
                subject: lease.subject().to_string(),
                status: ActionStatus::ERRORED,
                reason: reason.to_string(),
                pending: None,
            },
        };
        match self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
        {
            Ok(value) => value
                .downcast::<bool>()
                .map(|recorded| *recorded)
                .map_err(|_| Error::Other("invalid backfill failure result".into())),
            Err(error) => Err(match error.downcast_abort::<Error>() {
                Ok(error) => error,
                Err(error) => Error::Storage(error.into_storage()),
            }),
        }
    }

    /// Resume, as a job of its own, every backfill a restart interrupted, as
    /// Go's index build worker does: the open starts its drain and returns
    /// without waiting for it. Writers keep a resumed index current for their
    /// own documents, as during a fresh build, so the build runs alongside
    /// them. A close stops it at its next gate or batch with its record still
    /// in progress, and the next open resumes it again.
    pub fn start_resumed_index_backfills(self: &Arc<Self>) {
        let db = Arc::clone(self);
        spawn_task(self.pool(), "db::index_backfill_resume", async move {
            match db.resume_index_backfills().await {
                Ok(()) => {}
                Err(Error::DatabaseClosed) => {
                    tracing::info!("index backfill resume stopped by the database closing")
                }
                Err(error) => {
                    tracing::error!(%error, "interrupted index backfills could not be resumed")
                }
            }
        });
    }

    /// Resume and await the unfinished index backfills of `collection_id`.
    /// Built indexes have no action record and are never touched. A backfill
    /// already running in this process is awaited, not restarted.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    pub(crate) async fn await_index_backfills(&self, collection_id: &str) -> Result<()> {
        let mut pending = Vec::new();
        {
            let txn = self.new_txn(true).await?;
            {
                let systemstore = txn.systemstore()?;
                for (_, execution) in index_action_executions(&systemstore, collection_id).await? {
                    if execution.status != ActionStatus::IN_PROGRESS {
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
                        .and_then(|value| decode_progress(&value));
                    pending.push((execution, progress));
                }
            }
            txn.discard()?;
        }
        for (execution, progress) in pending {
            let Some(index_id) = execution.subject.parse::<u32>().ok() else {
                continue;
            };
            let index = self
                .find_collection_by_id(collection_id)?
                .and_then(|collection| {
                    let index = collection
                        .schema()
                        .indexes
                        .iter()
                        .find(|index| index.id == index_id)
                        .cloned()?;
                    Some((collection.name().to_string(), index))
                });
            let Some((collection_name, index)) = index else {
                self.clear_action(collection_id, Action::BACKFILL_INDEX, &execution.subject)
                    .await?;
                continue;
            };
            let (fence, last) = match progress {
                Some(progress) => progress,
                None => (self.reserve_doc_short_id_fence().await?, 0),
            };
            let lease =
                match self.resume_action(collection_id, Action::BACKFILL_INDEX, &execution.subject)
                {
                    Ok(lease) => Some(lease),
                    Err(Error::ActionInProgress { .. }) => {
                        self.wait_for_action(
                            collection_id,
                            Action::BACKFILL_INDEX,
                            &execution.subject,
                        )
                        .await;
                        if self.is_closed() {
                            return Err(Error::DatabaseClosed);
                        }
                        None
                    }
                    Err(error) => return Err(error),
                };
            if let Some(lease) = lease {
                let plan = BackfillPlan::new(&collection_name, collection_id, &index, fence, last);
                self.backfill_index(lease, plan).await?;
                if self.is_closed() {
                    return Err(Error::DatabaseClosed);
                }
            }
            self.check_backfill_settled(collection_id, &collection_name, &index.name, index_id)
                .await?;
        }
        Ok(())
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    async fn check_backfill_settled(
        &self,
        collection_id: &str,
        collection_name: &str,
        index_name: &str,
        index_id: u32,
    ) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let execution = {
            let systemstore = txn.systemstore()?;
            index_action_executions(&systemstore, collection_id)
                .await?
                .remove(&index_id)
        };
        txn.discard()?;
        match execution {
            Some(execution) if execution.status == ActionStatus::ERRORED => {
                Err(crate::backup::BackupError::IndexNotBuilt(Box::new((
                    index_name.to_string(),
                    collection_name.to_string(),
                    execution.reason,
                )))
                .into())
            }
            Some(execution) if execution.status == ActionStatus::IN_PROGRESS => {
                Err(crate::backup::BackupError::IndexNotBuilt(Box::new((
                    index_name.to_string(),
                    collection_name.to_string(),
                    "the backfill did not finish".to_string(),
                )))
                .into())
            }
            _ => Ok(()),
        }
    }

    /// Resume every backfill a restart interrupted, one after another, and
    /// return once each has run to its end or stopped.
    /// [`Self::start_resumed_index_backfills`] runs this once the database
    /// is open.
    pub async fn resume_index_backfills(&self) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let mut pending = Vec::new();
        {
            let systemstore = txn.systemstore()?;
            for execution in action_executions(&systemstore).await? {
                if execution.action != Action::BACKFILL_INDEX {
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
                    .and_then(|value| decode_progress(&value));
                pending.push((execution, progress));
            }
        }
        txn.discard()?;

        for (execution, progress) in pending {
            let index = execution.subject.parse::<u32>().ok().and_then(|index_id| {
                self.find_collection_by_id(&execution.collection_id)
                    .ok()
                    .flatten()
                    .and_then(|collection| {
                        let index = collection
                            .schema()
                            .indexes
                            .iter()
                            .find(|index| index.id == index_id)
                            .cloned()?;
                        Some((collection.name().to_string(), index))
                    })
            });
            let Some((collection_name, index)) = index else {
                tracing::warn!(
                    collection_id = %execution.collection_id,
                    index = %execution.subject,
                    "clearing an index backfill whose index no longer exists"
                );
                self.clear_action(
                    &execution.collection_id,
                    execution.action,
                    &execution.subject,
                )
                .await?;
                continue;
            };
            if execution.status != ActionStatus::IN_PROGRESS {
                continue;
            }
            let (fence, last) = match progress {
                Some(progress) => progress,
                None => (self.reserve_doc_short_id_fence().await?, 0),
            };
            let lease = self.resume_action(
                &execution.collection_id,
                execution.action,
                &execution.subject,
            )?;
            tracing::info!(
                collection_id = %execution.collection_id,
                index_id = index.id,
                last,
                "resuming index backfill"
            );
            let plan = BackfillPlan::new(
                &collection_name,
                &execution.collection_id,
                &index,
                fence,
                last,
            );
            self.backfill_index(lease, plan).await?;
        }
        Ok(())
    }

    async fn backfill_batches(
        &self,
        plan: &BackfillPlan,
        lease: &ActionExecutionLease,
    ) -> Result<usize> {
        let mut last = plan.last;
        let mut indexed = 0;
        let limit = self.options().backfill_batch_docs();
        let mut max_docs = limit;
        loop {
            if let Some(gate) = &self.options().index_build_gate {
                // A close stops the wait, as Go's gate honours its context:
                // the pool stops only once this task ends.
                let entered = std::pin::pin!(gate.enter(&plan.collection_id, plan.index_id));
                let closing = std::pin::pin!(self.closing());
                if let futures::future::Either::Right(_) =
                    futures::future::select(entered, closing).await
                {
                    return Err(Error::DatabaseClosed);
                }
            }
            let batch = self.backfill_batch(plan, last, &mut max_docs).await?;
            // A commit doubles the page; the configured batch still bounds it.
            max_docs = max_docs.min(limit);
            indexed += batch.indexed;
            if let Some(id) = batch.last_doc_short_id {
                last = id;
            }
            if batch.exhausted {
                break;
            }
        }

        let attempt = FinishIndexAttempt {
            collection: self.require_collection(&plan.collection_name)?,
            plan: plan.clone(),
            cache: Arc::clone(&self.collections),
            event_bus: self.event_bus().cloned(),
            execution: ActionExecution {
                collection_id: lease.collection_id().to_string(),
                action: lease.action(),
                subject: lease.subject().to_string(),
                status: ActionStatus::COMPLETED,
                reason: String::new(),
                pending: None,
            },
        };
        match self
            .store()
            .transact_retry(self.options().retry_options(), Box::new(attempt))
            .await
        {
            Ok(_) => {}
            Err(error) => {
                return Err(match error.downcast_abort::<Error>() {
                    Ok(error) => error,
                    Err(error) => Error::Storage(error.into_storage()),
                })
            }
        }
        Ok(indexed)
    }

    async fn backfill_batch(
        &self,
        plan: &BackfillPlan,
        last: u64,
        max_docs: &mut usize,
    ) -> Result<BatchIndexResult> {
        let page = BackfillPage {
            collection: self.require_collection(&plan.collection_name)?,
            plan: plan.clone(),
            last,
            lens_store: Arc::clone(self.lens_store()),
            drains: self.owed.requests.clone(),
        };
        self.run_page(page, max_docs).await
    }
}

/// One backfill batch: the documents after `last` and below the fence.
struct BackfillPage {
    collection: Collection,
    plan: BackfillPlan,
    last: u64,
    lens_store: Arc<dyn TransformStore>,
    drains: crate::owed::Requests,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for BackfillPage {
    type Output = BatchIndexResult;

    async fn run(
        &mut self,
        txn: &mut datastore::BasicTxn,
        size: usize,
    ) -> Result<BatchIndexResult> {
        self.index(txn.datastore(), txn.systemstore(), size).await
    }
}

impl BackfillPage {
    async fn index(
        &self,
        datastore: NamespaceView,
        systemstore: NamespaceView,
        max_docs: usize,
    ) -> Result<BatchIndexResult> {
        let collection = crate::collection::loader::load_collection_for_write_attempt(
            &systemstore,
            self.collection.name(),
            &self.collection,
            true,
        )
        .await?;
        ensure_backfill_index_unchanged(&self.plan, &collection)?;
        let versions =
            get_collections_by_collection_id(&systemstore, &self.plan.collection_id).await?;
        let history = build_collection_history(&versions, collection.version_id())
            .ok_or_else(|| Error::Lens("failed to build backfill migration history".into()))?;
        let mut source = MigratingSource {
            inner: BackfillSource::open_range(
                collection.clone(),
                datastore.clone(),
                systemstore.clone(),
                (self.last > 0).then_some(self.last),
                Some(self.plan.fence),
            )
            .await?,
            collection: collection.clone(),
            datastore: datastore.clone(),
            systemstore: systemstore.clone(),
            lens_store: Arc::clone(&self.lens_store),
            history,
            drains: self.drains.clone(),
        };
        let batch = index_batch(
            &collection,
            &datastore,
            &systemstore,
            &self.plan,
            &mut source,
            max_docs,
        )
        .await?;
        Ok(batch)
    }
}

pub(super) fn ensure_backfill_index_unchanged(
    expected: &BackfillPlan,
    current: &Collection,
) -> Result<()> {
    if current.collection_id() != expected.collection_id() {
        return Err(Error::Other(format!(
            "collection '{}' was replaced during backfill",
            expected.collection_name()
        )));
    }
    let index_name = &expected.index_name;
    let current_index = current
        .get_index(index_name)
        .ok_or_else(|| Error::Other(format!("index '{index_name}' disappeared during backfill")))?;
    // Index IDs are never reused: a retired ID raises the collection's
    // sequence floor, and schema validation rejects index mutations on an
    // existing version. An unchanged ID therefore names the same definition.
    if current_index.id != expected.index_id {
        return Err(Error::Other(format!(
            "index '{index_name}' changed during backfill"
        )));
    }
    Ok(())
}

/// The raw documents below the fence, each one at an older schema version
/// with a transform on its path migrated and persisted first.
struct MigratingSource {
    inner: BackfillSource,
    collection: Collection,
    datastore: NamespaceView,
    systemstore: NamespaceView,
    lens_store: Arc<dyn TransformStore>,
    history: History,
    drains: crate::owed::Requests,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentSource for MigratingSource {
    async fn next(&mut self) -> crate::index::error::Result<Option<(u64, Document)>> {
        use crate::index::error::Error as IndexError;

        let Some((doc_short_id, doc)) = self.inner.next().await? else {
            return Ok(None);
        };
        let ToActive::Migrated {
            document: migrated,
            complete,
        } = migrate_to_active(&doc, &self.collection, &self.history, &self.lens_store)
            .await
            .map_err(|error| IndexError::Other(error.to_string()))?
        else {
            return Ok(Some((doc_short_id, doc)));
        };
        if complete {
            cache_migrated_document_with_indexes(
                &self.datastore,
                &self.systemstore,
                &self.collection,
                &migrated,
                Some(&self.drains),
            )
            .await
            .map_err(|e| IndexError::Other(e.to_string()))?;
        }
        Ok(Some((doc_short_id, migrated)))
    }
}

async fn index_batch(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    plan: &BackfillPlan,
    source: &mut MigratingSource,
    max_docs: usize,
) -> Result<BatchIndexResult> {
    let manager = IndexManager::from_collection(
        collection.schema().resolved_root_id(),
        collection.schema(),
        collection.crdts(),
    )?
    .over_collection(collection);
    let batch = manager
        .index_batch_from(
            datastore,
            &plan.index_name,
            source,
            collection.schema(),
            max_docs,
        )
        .await?;
    if let Some(id) = batch.last_doc_short_id {
        systemstore
            .set(
                &plan.progress_key().bytes(),
                &encode_progress(plan.fence, id),
            )
            .await
            .map_err(Error::from)?;
    }
    Ok(batch)
}
