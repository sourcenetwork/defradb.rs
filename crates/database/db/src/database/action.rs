use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::{HashMapExt, RapidHashMap};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use defra_core::{Action, ActionExecution, ActionStatus};
use storage::corekv::{IterOptions, Key, Store};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey, ActionStatusKey};

use crate::error::{Error, Result};

mod view_outcome;
mod view_recovery;
pub(crate) use view_outcome::ViewActionOutcome;
pub(crate) use view_recovery::{view_outcome_drive, ViewCleanupCheckpoint};

/// The wait a collection action takes after committing its start record.
pub type ActionStartWait<'gate> =
    std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'gate>>;

/// An embedder hook at the committed start of a collection-wide action.
pub trait ActionStartGate: Send + Sync {
    fn enter<'gate>(
        &'gate self,
        collection_id: &'gate str,
        action: Action,
    ) -> ActionStartWait<'gate>;
}

pub fn encode_status(status: ActionStatus) -> Vec<u8> {
    let mut value = status.value();
    let mut encoded = Vec::with_capacity(3);
    while value >= 0x80 {
        encoded.push(value as u8 | 0x80);
        value >>= 7;
    }
    encoded.push(value as u8);
    encoded
}

pub fn decode_status(bytes: &[u8]) -> Option<ActionStatus> {
    let mut value = 0u32;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if index >= 3 {
            return None;
        }
        value |= u32::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if index + 1 != bytes.len() {
                return None;
            }
            return u16::try_from(value).ok().map(ActionStatus::new);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActionKey {
    collection_id: String,
    action: Action,
    subject: String,
}

pub struct ActionRegistry {
    pub active: HopscotchMap<ActionKey, (), RandomState>,
    view_delivered: HopscotchMap<ActionKey, u64, RandomState>,
    view_resume_after: AtomicU64,
    view_registration_resume_after: AtomicU64,
}

impl Default for ActionRegistry {
    fn default() -> Self {
        Self {
            active: HopscotchMap::with_hasher(RandomState::default()),
            view_delivered: HopscotchMap::with_hasher(RandomState::default()),
            view_resume_after: AtomicU64::new(0),
            view_registration_resume_after: AtomicU64::new(0),
        }
    }
}

impl ActionRegistry {
    /// True when no process-local action claim is held.
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }
}

/// Owns the process-local claim for one collection-wide action.
///
/// Dropping the lease always releases the claim, including when the operation
/// future is cancelled or persisting its terminal state fails. The status in
/// the system store remains the externally visible lifecycle record and may be
/// overwritten by the next execution after a restart or abandoned operation.
pub struct ActionExecutionLease {
    claim: Arc<ActiveAction>,
    view_batch: Option<u64>,
}

struct ActiveAction {
    registry: Arc<ActionRegistry>,
    key: ActionKey,
}

impl ActiveAction {
    fn delivered(&self, batch: Option<u64>) -> bool {
        batch.is_some_and(|id| self.registry.view_delivered.get(&self.key) == Some(id))
    }

    fn publish_terminal(
        &self,
        batch: Option<u64>,
        bus: &dyn events::Bus,
        execution: ActionExecution,
    ) {
        if self.delivered(batch) {
            return;
        }
        bus.publish(events::Message::action_execution(execution));
        if let Some(id) = batch {
            self.registry.view_delivered.insert(self.key.clone(), id);
        }
    }
}

impl ActionExecutionLease {
    fn acquire(
        registry: Arc<ActionRegistry>,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<Self> {
        let key = ActionKey {
            collection_id: collection_id.to_string(),
            action,
            subject: subject.to_string(),
        };
        if registry.active.insert_if_absent(key.clone(), ()).is_some() {
            return Err(Error::ActionInProgress {
                collection_id: collection_id.to_string(),
                action: action.value(),
            });
        }
        Ok(Self {
            claim: Arc::new(ActiveAction { registry, key }),
            view_batch: None,
        })
    }

    pub(crate) fn collection_id(&self) -> &str {
        &self.claim.key.collection_id
    }

    pub(crate) fn action(&self) -> Action {
        self.claim.key.action
    }

    pub(crate) fn subject(&self) -> &str {
        &self.claim.key.subject
    }

    pub(super) fn forget_view_delivery(&self) {
        if let Some(id) = self.view_batch {
            self.claim
                .registry
                .view_delivered
                .remove_if(&self.claim.key, |delivered| *delivered == id);
        }
    }
}

/// Every key an action's record is spread over.
fn action_record_keys(collection_id: &str, action: Action, subject: &str) -> [Vec<u8>; 3] {
    [
        ActionStatusKey::with_subject(collection_id, action, subject).bytes(),
        ActionReasonKey::new(collection_id, action, subject).bytes(),
        ActionProgressKey::new(collection_id, action, subject).bytes(),
    ]
}

async fn delete_keys(systemstore: &datastore::NamespaceView, keys: &[Vec<u8>]) -> Result<()> {
    for key in keys {
        systemstore.delete(key).await.map_err(Error::from)?;
    }
    Ok(())
}

/// Delete every key of an action's record from `systemstore`.
pub(crate) async fn delete_action_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
) -> Result<()> {
    delete_keys(
        systemstore,
        &action_record_keys(collection_id, action, subject),
    )
    .await
}

/// Start the durable action in the transaction that defines its work.
pub(crate) async fn stage_action_start(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
) -> Result<()> {
    let [status, reason, progress] = action_record_keys(collection_id, action, subject);
    systemstore
        .set(&status, &encode_status(ActionStatus::IN_PROGRESS))
        .await?;
    delete_keys(systemstore, &[reason, progress]).await
}

/// Mark an action's record errored with `reason`, keeping its progress.
pub(crate) async fn stage_action_failure(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
    reason: &str,
) -> Result<()> {
    let [status_key, reason_key, _] = action_record_keys(collection_id, action, subject);
    systemstore
        .set(&status_key, &encode_status(ActionStatus::ERRORED))
        .await
        .map_err(Error::from)?;
    systemstore
        .set(&reason_key, reason.as_bytes())
        .await
        .map_err(Error::from)
}

impl Drop for ActiveAction {
    fn drop(&mut self) {
        self.registry.active.remove(&self.key);
    }
}

impl<S> crate::database::DB<S>
where
    S: Store,
{
    pub async fn register_action(
        &self,
        collection_id: &str,
        action: Action,
    ) -> Result<ActionExecutionLease> {
        self.register_action_with_subject(collection_id, action, "")
            .await
    }

    pub async fn register_action_with_subject(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        let lease = self
            .stage_action(&systemstore, collection_id, action, subject)
            .await?;
        drop(systemstore);
        txn.commit().await?;
        self.publish_started_action(&lease);
        if let Some(gate) = &self.options().action_start_gate {
            gate.enter(collection_id, action).await;
        }
        Ok(lease)
    }

    pub async fn stage_action(
        &self,
        systemstore: &datastore::NamespaceView,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        let lease = ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            collection_id,
            action,
            subject,
        )?;
        if action == Action::REFRESH_DATASTORE && subject.is_empty() {
            view_recovery::check_view_action_available(systemstore, collection_id).await?;
        }
        stage_action_start(systemstore, collection_id, action, subject).await?;
        Ok(lease)
    }

    /// Claim a committed action for this process, leaving its durable record as is.
    pub(crate) fn resume_action(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            collection_id,
            action,
            subject,
        )
    }

    pub fn publish_started_action(&self, lease: &ActionExecutionLease) {
        if lease.action() == Action::REFRESH_DATASTORE && lease.subject().is_empty() {
            // A committed start has already checked that the prior batch no longer owns this key.
            lease
                .claim
                .registry
                .view_delivered
                .remove_if(&lease.claim.key, |prior| Some(*prior) != lease.view_batch);
        }
        self.publish_action(ActionExecution {
            collection_id: lease.collection_id().to_string(),
            action: lease.action(),
            subject: lease.subject().to_string(),
            status: ActionStatus::IN_PROGRESS,
            ..Default::default()
        });
    }

    /// Whether any action of `leases` still has its durable record. A commit
    /// that completed the action deleted every key of each record in the same
    /// transaction as the work it describes.
    pub(crate) async fn any_action_record_exists(
        &self,
        leases: &[ActionExecutionLease],
    ) -> Result<bool> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        for lease in leases {
            let key = ActionStatusKey::with_subject(
                lease.collection_id(),
                lease.action(),
                lease.subject(),
            );
            if systemstore
                .get(&key.bytes())
                .await
                .map_err(Error::from)?
                .is_some()
            {
                drop(systemstore);
                txn.discard()?;
                return Ok(true);
            }
        }
        drop(systemstore);
        txn.discard()?;
        Ok(false)
    }

    pub async fn fail_action(&self, lease: ActionExecutionLease, reason: &str) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        stage_action_failure(
            &systemstore,
            lease.collection_id(),
            lease.action(),
            lease.subject(),
            reason,
        )
        .await?;
        let [_, _, progress] =
            action_record_keys(lease.collection_id(), lease.action(), lease.subject());
        delete_keys(&systemstore, &[progress]).await?;
        drop(systemstore);
        txn.commit().await?;
        self.publish_failed_action(&lease, reason);
        Ok(())
    }

    pub(crate) fn publish_failed_action(&self, lease: &ActionExecutionLease, reason: &str) {
        self.publish_action(ActionExecution {
            collection_id: lease.collection_id().to_string(),
            action: lease.action(),
            subject: lease.subject().to_string(),
            status: ActionStatus::ERRORED,
            reason: reason.to_string(),
            pending: None,
        });
    }

    pub async fn complete_action(&self, lease: ActionExecutionLease) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        self.stage_action_completion(&systemstore, &lease).await?;
        drop(systemstore);
        txn.commit().await?;
        self.publish_completed_action(&lease);
        Ok(())
    }

    pub(crate) async fn stage_action_completion(
        &self,
        systemstore: &datastore::NamespaceView,
        lease: &ActionExecutionLease,
    ) -> Result<()> {
        delete_keys(
            systemstore,
            &action_record_keys(lease.collection_id(), lease.action(), lease.subject()),
        )
        .await
    }

    /// Announce that the action of `lease` completed, once the commit that
    /// cleared its record has landed.
    pub(crate) fn publish_completed_action(&self, lease: &ActionExecutionLease) {
        let Some(bus) = self.event_bus() else {
            return;
        };
        lease.claim.publish_terminal(
            lease.view_batch,
            bus.as_ref(),
            ActionExecution {
                collection_id: lease.collection_id().to_string(),
                action: lease.action(),
                subject: lease.subject().to_string(),
                status: ActionStatus::COMPLETED,
                ..Default::default()
            },
        );
    }

    pub async fn clear_action(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        if action == Action::REFRESH_DATASTORE && subject.is_empty() {
            view_recovery::check_view_action_available(&systemstore, collection_id).await?;
        }
        delete_keys(
            &systemstore,
            &action_record_keys(collection_id, action, subject),
        )
        .await?;
        drop(systemstore);
        txn.commit().await
    }

    /// [`Self::list_actions_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn list_actions(&self) -> Result<Vec<ActionExecution>> {
        self.list_actions_as(&defra_core::RequestContext::ambient())
            .await
    }

    /// List actions that are in progress or ended with an error.
    pub async fn list_actions_as(
        &self,
        context: &defra_core::RequestContext,
    ) -> Result<Vec<ActionExecution>> {
        self.check_node_access_as(context, acp::nac::NodePermission::ActionList)
            .await?;

        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let executions = action_executions(&systemstore).await?;
        drop(systemstore);
        txn.discard()?;
        Ok(executions)
    }

    /// [`Self::list_index_actions_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn list_index_actions(
        &self,
        collection_id: &str,
    ) -> Result<RapidHashMap<u32, ActionExecution>> {
        self.list_index_actions_as(&defra_core::RequestContext::ambient(), collection_id)
            .await
    }

    pub async fn list_index_actions_as(
        &self,
        context: &defra_core::RequestContext,
        collection_id: &str,
    ) -> Result<RapidHashMap<u32, ActionExecution>> {
        self.check_collection_or_node_access_as(
            context,
            (!collection_id.is_empty()).then_some(collection_id),
            acp::nac::NodePermission::IndexList,
        )
        .await?;

        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let executions = index_listing_executions(&systemstore, collection_id).await?;
        drop(systemstore);
        txn.discard()?;
        Ok(executions)
    }

    fn publish_action(&self, execution: ActionExecution) {
        if let Some(bus) = self.event_bus() {
            bus.publish(events::Message::action_execution(execution));
        }
    }
}

/// Every action record in the store, in progress or ended with an error.
pub(crate) async fn action_executions(
    systemstore: &datastore::NamespaceView,
) -> Result<Vec<ActionExecution>> {
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(ActionStatusKey::prefix()))
        .await
        .map_err(Error::from)?;
    let pairs = iter.collect_all().await.map_err(Error::Storage)?;
    iter.close().await.map_err(Error::Storage)?;

    let mut executions = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let key = ActionStatusKey::parse(&pair.key).ok_or_else(|| {
            Error::Serialization(format!(
                "invalid action status key: {}",
                String::from_utf8_lossy(&pair.key)
            ))
        })?;
        let status = decode_status(&pair.value).ok_or_else(|| {
            Error::Serialization(format!(
                "invalid action status for collection '{}'",
                key.collection_id
            ))
        })?;
        let reason = action_reason(systemstore, &key).await?;
        executions.push(ActionExecution {
            collection_id: key.collection_id,
            action: key.action,
            subject: key.subject,
            status,
            reason,
            pending: None,
        });
    }
    Ok(executions)
}

/// The reason recorded on the action `key` names, or empty. It is shown and
/// never decided on, so it is read unvalidated: an action that records a
/// reason while a transaction lists it does not abort that transaction.
async fn action_reason(
    systemstore: &datastore::NamespaceView,
    key: &ActionStatusKey,
) -> Result<String> {
    let reason_key = ActionReasonKey::new(&key.collection_id, key.action, &key.subject).bytes();
    Ok(systemstore
        .get_parts(&reason_key, &[])
        .await
        .map_err(Error::from)?
        .map(|value| String::from_utf8_lossy(&value).into_owned())
        .unwrap_or_default())
}

pub(crate) async fn index_action_statuses(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionStatus>> {
    Ok(index_action_executions(systemstore, collection_id)
        .await?
        .into_iter()
        .map(|(index_id, execution)| (index_id, execution.status))
        .collect())
}

/// [`index_action_executions`] as an index listing shows them: a unique
/// index the owed reindex could not fill, because a migration gave two
/// documents one of its values, lists as a failed build with the reason.
pub(crate) async fn index_listing_executions(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    let mut executions = index_action_executions(systemstore, collection_id).await?;
    if let Some((index_id, reason)) =
        crate::definition::migration::owed_failure(systemstore, collection_id).await?
    {
        executions
            .entry(index_id)
            .or_insert_with(|| ActionExecution {
                collection_id: collection_id.to_string(),
                action: Action::BACKFILL_INDEX,
                subject: index_id.to_string(),
                status: ActionStatus::ERRORED,
                reason,
                pending: None,
            });
    }
    Ok(executions)
}

pub(crate) async fn index_action_executions(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    index_action_records(systemstore, collection_id).await
}

async fn index_action_records(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    let mut iter = systemstore
        .iterator(
            IterOptions::new().with_prefix(ActionStatusKey::action_prefix(
                collection_id,
                Action::BACKFILL_INDEX,
            )),
        )
        .await
        .map_err(Error::from)?;
    let pairs = iter.collect_all().await.map_err(Error::Storage)?;
    iter.close().await.map_err(Error::Storage)?;

    let mut executions = RapidHashMap::new();
    for pair in pairs {
        let Some(key) = ActionStatusKey::parse(&pair.key) else {
            continue;
        };
        if key.action != Action::BACKFILL_INDEX {
            continue;
        }
        let Some(status) = decode_status(&pair.value) else {
            continue;
        };
        let Ok(index_id) = key.subject.parse() else {
            continue;
        };
        let reason = action_reason(systemstore, &key).await?;
        executions.insert(
            index_id,
            ActionExecution {
                collection_id: key.collection_id,
                action: key.action,
                subject: key.subject,
                status,
                reason,
                pending: None,
            },
        );
    }
    Ok(executions)
}
