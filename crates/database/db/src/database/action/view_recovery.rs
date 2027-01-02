//! The durable handoff between a view request and action maintenance.

mod drive;
mod registration_drive;

pub(crate) use drive::view_outcome_drive;

use std::sync::Arc;

use datastore::NamespaceView;
use serde::{Deserialize, Serialize};
use storage::corekv::Store;

use super::{ActionExecutionLease, ViewActionOutcome};
use crate::database::DB;
use crate::error::{Error, Result};
use crate::txn::{
    RegisteredAcpObject, ViewRegistrationCheckpointKey, ViewRegistrationDispatch,
    ViewRegistrationIntent, ViewRegistrationPhase,
};
use rapidhash::RapidHashSet;

const BATCH_PREFIX: &[u8] = b"/view-outcome/batch/";
const CLEANUP_PREFIX: &[u8] = b"/view-outcome/cleanup/";
const SEQUENCE: &[u8] = b"/view-outcome/sequence";
const INTERRUPTED: &str = "view execution was interrupted before its outcome could be recorded";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) enum ViewCleanupCheckpoint {
    None,
    AwaitingEvidence {
        creator: String,
        candidates: Vec<RegisteredAcpObject>,
        owned: Vec<RegisteredAcpObject>,
        #[serde(default)]
        receipts: Vec<(RegisteredAcpObject, acp::VeraRegistrationReceipt)>,
        #[serde(default)]
        attempts: Vec<ViewRegistrationIntent>,
    },
    AwaitingAuthority {
        creator: String,
        objects: Vec<RegisteredAcpObject>,
        #[serde(default)]
        receipts: Vec<(RegisteredAcpObject, acp::VeraRegistrationReceipt)>,
    },
}

impl ViewCleanupCheckpoint {
    fn attempts(&self) -> &[ViewRegistrationIntent] {
        match self {
            Self::AwaitingEvidence { attempts, .. } => attempts,
            _ => &[],
        }
    }

    fn parked_cause(&self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::AwaitingEvidence { .. } => Some("registration outcome is not attributable"),
            Self::AwaitingAuthority { .. } => {
                Some("verified provider cleanup replay is unavailable")
            }
        }
    }
}

#[derive(Clone, Copy)]
enum RegistrationEdit {
    Release(acp::ViewRegistrationPermit),
    CancelPlanned,
}

impl ViewRegistrationCheckpointKey {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::ActionBatch(id) => batch_key(id),
            Self::Standalone(id) => cleanup_key(id),
        }
    }

    fn decode(self, bytes: &[u8]) -> Result<(Option<Batch>, ViewCleanupCheckpoint)> {
        match self {
            Self::ActionBatch(_) => {
                let mut batch = decode(bytes)?;
                let cleanup = std::mem::replace(&mut batch.cleanup, ViewCleanupCheckpoint::None);
                Ok((Some(batch), cleanup))
            }
            Self::Standalone(_) => serde_json::from_slice(bytes)
                .map(|cleanup| (None, cleanup))
                .map_err(|error| Error::Serialization(error.to_string())),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl acp::ViewRegistrationDispatch for ViewRegistrationDispatch {
    async fn release(
        &self,
        attempt: acp::AppAttemptId,
        journal: acp::ViewJournalId,
    ) -> acp::Result<acp::ViewRegistrationPermit> {
        let permit = acp::ViewRegistrationPermit { attempt, journal };
        self.db
            .edit_registration_checkpoint(self.key, RegistrationEdit::Release(permit))
            .await
            .map_err(|error| match error {
                Error::DocumentAcp(error) => error,
                Error::Storage(source) => acp::Error::ViewRegistrationDispatchStorage(source),
                error => acp::Error::StorageTransaction {
                    operation: "release a planned view registration".into(),
                    details: error.to_string(),
                },
            })?;
        Ok(permit)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Phase {
    NoAttempt,
    Attempted,
}

#[derive(Serialize, Deserialize)]
struct Batch {
    ids: Vec<String>,
    /// The subject of each of `ids`' build records, in the same order: the
    /// view CID its build was of. A batch written before subjects were
    /// recorded has none, and its records have the empty subject.
    #[serde(default)]
    subjects: Vec<String>,
    phase: Phase,
    cleanup: ViewCleanupCheckpoint,
}

fn batch_key(id: u64) -> Vec<u8> {
    [BATCH_PREFIX, &id.to_be_bytes()].concat()
}

pub(super) fn owner_key(collection: &str) -> Vec<u8> {
    [b"/view-outcome/owner/", collection.as_bytes()].concat()
}

fn cleanup_key(id: u64) -> Vec<u8> {
    [CLEANUP_PREFIX, &id.to_be_bytes()].concat()
}

fn encode<T>(value: &T) -> Result<Vec<u8>>
where
    T: Serialize,
{
    serde_json::to_vec(value).map_err(|error| Error::Serialization(error.to_string()))
}

fn decode(bytes: &[u8]) -> Result<Batch> {
    serde_json::from_slice(bytes).map_err(|error| Error::Serialization(error.to_string()))
}

pub(super) async fn batch_owns_action(
    system: &NamespaceView,
    collection: &str,
    batch: u64,
) -> Result<bool> {
    Ok(system.get(&owner_key(collection)).await?.as_deref() == Some(&batch.to_be_bytes()[..]))
}

pub(super) async fn check_view_action_available(
    system: &NamespaceView,
    collection: &str,
) -> Result<()> {
    if system.get(&owner_key(collection)).await?.is_some() {
        return Err(Error::ActionInProgress {
            collection_id: collection.to_owned(),
            action: crate::Action::REFRESH_DATASTORE.value(),
        });
    }
    Ok(())
}

/// Whether the errored refresh record of `collection` for `subject` is one of a
/// build that a stop ended, as recovery records it.
pub(super) async fn was_interrupted(
    system: &NamespaceView,
    collection: &str,
    subject: &str,
) -> Result<bool> {
    let [_, reason, _] =
        super::action_record_keys(collection, crate::Action::REFRESH_DATASTORE, subject);
    Ok(system.get(&reason).await?.as_deref() == Some(INTERRUPTED.as_bytes()))
}

impl DB {
    pub(crate) fn view_registration_dispatch(
        self: &Arc<Self>,
        actions: Option<&[ActionExecutionLease]>,
        standalone: Option<u64>,
    ) -> Result<ViewRegistrationDispatch> {
        let key = actions
            .and_then(|leases| leases.first())
            .and_then(|lease| lease.view_batch)
            .map(ViewRegistrationCheckpointKey::ActionBatch)
            .or_else(|| standalone.map(ViewRegistrationCheckpointKey::Standalone))
            .ok_or_else(|| Error::Other("view registration has no durable checkpoint".into()))?;
        Ok(ViewRegistrationDispatch {
            db: self.clone(),
            key,
        })
    }

    pub(crate) async fn cancel_view_registration_plan(
        self: &Arc<Self>,
        key: ViewRegistrationCheckpointKey,
    ) -> Result<Vec<ViewRegistrationIntent>> {
        Ok(self
            .edit_registration_checkpoint(key, RegistrationEdit::CancelPlanned)
            .await?
            .attempts()
            .to_vec())
    }

    async fn edit_registration_checkpoint(
        self: &Arc<Self>,
        location: ViewRegistrationCheckpointKey,
        edit: RegistrationEdit,
    ) -> Result<ViewCleanupCheckpoint> {
        self.transact_db(move |txn| {
            Box::pin(async move {
                let system = txn.systemstore()?;
                let key = location.bytes();
                let closed = || Error::DocumentAcp(acp::Error::ViewRegistrationDispatchClosed);
                let Some(bytes) = system.get(&key).await? else {
                    return match edit {
                        RegistrationEdit::Release(_) => Err(closed()),
                        RegistrationEdit::CancelPlanned => Ok(ViewCleanupCheckpoint::None),
                    };
                };
                let (batch, mut cleanup) = location.decode(&bytes)?;
                let ViewCleanupCheckpoint::AwaitingEvidence { attempts, candidates, owned, .. } = &mut cleanup else {
                    return match edit {
                        RegistrationEdit::Release(_) => Err(closed()),
                        RegistrationEdit::CancelPlanned => Ok(cleanup),
                    };
                };
                match edit {
                    RegistrationEdit::Release(permit) => {
                        let planned = attempts.iter_mut().find(|attempt| {
                            attempt.id == permit.attempt
                                && matches!(attempt.dispatch, Some(ViewRegistrationPhase::Planned(journal)) if journal == permit.journal)
                        }).ok_or_else(closed)?;
                        planned.dispatch = Some(ViewRegistrationPhase::Released(permit.journal));
                        for object in &planned.objects {
                            if !candidates.contains(object) && !owned.contains(object) {
                                candidates.push(object.clone());
                            }
                        }
                    }
                    RegistrationEdit::CancelPlanned => {
                        let before = attempts.len();
                        attempts.retain(|intent| !matches!(intent.dispatch, Some(ViewRegistrationPhase::Planned(_))));
                        if attempts.is_empty() && candidates.is_empty() && owned.is_empty() {
                            cleanup = ViewCleanupCheckpoint::None;
                        } else if attempts.len() == before {
                            return Ok(cleanup);
                        }
                    }
                }
                let bytes = if let Some(mut batch) = batch {
                    batch.cleanup = cleanup.clone();
                    encode(&batch)?
                } else if matches!(cleanup, ViewCleanupCheckpoint::None) {
                    system.delete(&key).await?;
                    return Ok(cleanup);
                } else {
                    encode(&cleanup)?
                };
                system.set(&key, &bytes).await?;
                Ok(cleanup)
            })
        }).await
    }
    pub(crate) fn claim_view_registration_cleanup(&self, id: u64) -> Result<ActionExecutionLease> {
        // The reserved subject has no visible action status or events.
        self.resume_action(
            "",
            crate::Action::REFRESH_DATASTORE,
            &format!("view-registration/{id}"),
        )
    }
    pub(crate) async fn allocate_view_action_batch(&self) -> Result<u64> {
        Ok(storage::stores::Systemstore::new(self.store().clone())
            .allocate(SEQUENCE, 1)
            .await?
            .start)
    }

    pub(crate) async fn stage_view_action_batch(
        &self,
        system: &NamespaceView,
        id: u64,
        leases: &mut [ActionExecutionLease],
    ) -> Result<()> {
        let ids = leases
            .iter()
            .map(|lease| lease.collection_id().to_owned())
            .collect();
        let subjects = leases
            .iter()
            .map(|lease| lease.subject().to_owned())
            .collect();
        let batch = Batch {
            ids,
            subjects,
            phase: Phase::NoAttempt,
            cleanup: ViewCleanupCheckpoint::None,
        };
        for lease in leases {
            system
                .set(&owner_key(lease.collection_id()), &id.to_be_bytes())
                .await?;
            lease.view_batch = Some(id);
        }
        system.set(&batch_key(id), &encode(&batch)?).await?;
        Ok(())
    }

    pub(crate) async fn checkpoint_view_action_attempt(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        attempted: bool,
        cleanup: ViewCleanupCheckpoint,
    ) -> Result<()> {
        let Some(id) = actions.first().and_then(|action| action.view_batch) else {
            return Ok(());
        };
        self.transact_db(move |txn| {
            let cleanup = cleanup.clone();
            Box::pin(async move {
                let system = txn.systemstore()?;
                let key = batch_key(id);
                let mut batch = decode(&system.get(&key).await?.ok_or_else(|| {
                    Error::Other(format!("missing view action batch {id} before attempt"))
                })?)?;
                if attempted {
                    batch.phase = Phase::Attempted;
                }
                batch.cleanup = cleanup;
                system.set(&key, &encode(&batch)?).await?;
                Ok(())
            })
        })
        .await
    }

    pub(crate) async fn checkpoint_standalone_view_cleanup(
        self: &Arc<Self>,
        id: u64,
        cleanup: ViewCleanupCheckpoint,
    ) -> Result<()> {
        self.transact_db(move |txn| {
            let cleanup = cleanup.clone();
            Box::pin(async move {
                let system = txn.systemstore()?;
                let key = cleanup_key(id);
                if matches!(cleanup, ViewCleanupCheckpoint::None) {
                    system.delete(&key).await?;
                } else {
                    system.set(&key, &encode(&cleanup)?).await?;
                }
                Ok(())
            })
        })
        .await
    }

    pub(crate) async fn checkpoint_view_registration(
        self: &Arc<Self>,
        actions: Option<&[ActionExecutionLease]>,
        standalone: Option<u64>,
        cleanup: ViewCleanupCheckpoint,
    ) -> Result<()> {
        if let Some(actions) = actions {
            self.checkpoint_view_action_attempt(actions, false, cleanup)
                .await
        } else if let Some(id) = standalone {
            self.checkpoint_standalone_view_cleanup(id, cleanup).await
        } else {
            Ok(())
        }
    }

    pub(crate) async fn retire_standalone_view_cleanup(
        &self,
        system: &NamespaceView,
        id: u64,
    ) -> Result<()> {
        system.delete(&cleanup_key(id)).await?;
        Ok(())
    }

    pub(crate) async fn standalone_view_cleanup_is_owed(&self, id: u64) -> Result<bool> {
        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let owed = system.get(&cleanup_key(id)).await?.is_some();
        drop(system);
        txn.discard()?;
        Ok(owed)
    }

    pub(crate) async fn acknowledge_view_action_batch(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        park_cleanup: bool,
    ) -> Result<()> {
        let Some(id) = actions.first().and_then(|lease| lease.view_batch) else {
            return Ok(());
        };
        let parked = self
            .transact_db(move |txn| {
                Box::pin(async move {
                    let system = txn.systemstore()?;
                    let key = batch_key(id);
                    let Some(bytes) = system.get(&key).await? else {
                        return Ok(None);
                    };
                    let batch = decode(&bytes)?;
                    for collection in &batch.ids {
                        let key = owner_key(collection);
                        if system.get(&key).await?.as_deref() == Some(&id.to_be_bytes()[..]) {
                            system.delete(&key).await?;
                        }
                    }
                    // Only an unlanded batch parks its ACP cleanup. A landed
                    // commit keeps its registration whether or not the view
                    // has since been retired; parking it would leave an orphan
                    // cleanup record no sweep consumes.
                    let parked = if park_cleanup {
                        batch.cleanup.parked_cause()
                    } else {
                        None
                    };
                    if parked.is_some() {
                        system
                            .set(&cleanup_key(id), &encode(&batch.cleanup)?)
                            .await?;
                    }
                    system.delete(&key).await?;
                    Ok(parked)
                })
            })
            .await?;
        for action in actions {
            action.forget_view_delivery();
        }
        if let Some(cause) = parked {
            tracing::warn!(
                view_action_batch = id,
                cause,
                "view action settled; ACP cleanup remains owed"
            );
        }
        Ok(())
    }

    pub(crate) async fn finish_view_action_batch(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        park_cleanup: bool,
    ) {
        if let Err(error) = self
            .acknowledge_view_action_batch(actions, park_cleanup)
            .await
        {
            tracing::warn!(%error, "view outcome acknowledgment is still owed");
        }
    }

    async fn recover_view_action_batch(self: &Arc<Self>, id: u64, batch: Batch) -> Result<bool> {
        for collection in &batch.ids {
            if self.action_claim_is_busy(collection, crate::Action::REFRESH_DATASTORE, "") {
                return Ok(false);
            }
        }
        let mut actions = Vec::new();
        for (index, collection) in batch.ids.iter().enumerate() {
            let subject = batch.subjects.get(index).map_or("", String::as_str);
            match self.resume_action(collection, crate::Action::REFRESH_DATASTORE, subject) {
                Ok(mut action) => {
                    action.view_batch = Some(id);
                    actions.push(action);
                }
                Err(Error::ActionInProgress { .. }) => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let current = system.get(&batch_key(id)).await?;
        drop(system);
        txn.discard()?;
        let Some(current) = current else {
            return Ok(true);
        };
        let current = decode(&current)?;
        let outcome = self
            .reconcile_view_action_batch(
                &actions,
                INTERRUPTED,
                matches!(current.phase, Phase::NoAttempt),
            )
            .await?;
        if outcome == ViewActionOutcome::Busy {
            return Ok(false);
        }
        let park_cleanup = outcome == ViewActionOutcome::Failed;
        self.acknowledge_view_action_batch(&actions, park_cleanup)
            .await?;
        Ok(true)
    }

    async fn recover_bound_view_registrations(
        self: &Arc<Self>,
        standalone: u64,
        cleanup: ViewCleanupCheckpoint,
    ) -> Result<bool> {
        let ViewCleanupCheckpoint::AwaitingEvidence {
            creator,
            mut candidates,
            mut owned,
            mut receipts,
            mut attempts,
        } = cleanup
        else {
            return Ok(true);
        };
        let Some(provider) = self.document_acp() else {
            return Ok(attempts.is_empty());
        };
        if attempts.is_empty() {
            return Ok(true);
        }
        let mut resolved = RapidHashSet::default();
        let mut verified = RapidHashSet::default();
        let mut examined = RapidHashSet::default();
        let journal = provider.view_journal_id();
        for attempt in &mut attempts {
            examined.extend(attempt.objects.iter().cloned());
            if matches!(attempt.dispatch, Some(ViewRegistrationPhase::Released(origin))
                if journal != Some(origin))
            {
                continue;
            }
            if let Some(handoff) = attempt.handoff {
                if handoff.id != attempt.id {
                    return Err(Error::Other(
                        "durable view registration handoff named a different attempt".into(),
                    ));
                }
                // The origin can replay a lost ack using evidence already owned by the DB.
                if matches!(attempt.dispatch, Some(ViewRegistrationPhase::Released(_)))
                    && provider
                        .acknowledge_view_registration(handoff)
                        .await
                        .is_ok()
                {
                    resolved.insert(attempt.id);
                    continue;
                }
            }
            match provider.view_registration_outcome(attempt.id).await? {
                acp::ViewRegistrationLookup::Pending | acp::ViewRegistrationLookup::Unbound => {}
                acp::ViewRegistrationLookup::Settled(handoff) if handoff.id == attempt.id => {
                    verified.insert(attempt.id);
                    if attempt
                        .handoff
                        .is_some_and(|last| last.created && last != handoff)
                    {
                        // An old term's certificate cannot authorize removal on this term.
                        owned.retain(|object| !attempt.objects.contains(object));
                        receipts.retain(|(object, _)| !attempt.objects.contains(object));
                    }
                    attempt.handoff = Some(handoff);
                    if attempt.dispatch.is_none() {
                        attempt.dispatch = journal.map(ViewRegistrationPhase::Released);
                    }
                    if handoff.created {
                        for object in &attempt.objects {
                            if !owned.contains(object) {
                                owned.push(object.clone());
                            }
                            receipts.retain(|(previous, _)| previous != object);
                            receipts.push((object.clone(), handoff.receipt));
                        }
                    }
                }
                acp::ViewRegistrationLookup::Settled(_) => {
                    return Err(Error::Other(
                        "view registration receipt named a different attempt".into(),
                    ));
                }
            }
        }
        if verified.is_empty() && resolved.is_empty() {
            return Ok(false);
        }
        if !verified.is_empty() {
            self.checkpoint_standalone_view_cleanup(
                standalone,
                ViewCleanupCheckpoint::AwaitingEvidence {
                    creator: creator.clone(),
                    candidates: candidates.clone(),
                    owned: owned.clone(),
                    receipts: receipts.clone(),
                    attempts: attempts.clone(),
                },
            )
            .await?;
            for attempt in &attempts {
                if let Some(handoff) = attempt.handoff.filter(|_| verified.contains(&attempt.id)) {
                    provider.acknowledge_view_registration(handoff).await?;
                    resolved.insert(attempt.id);
                }
            }
        }
        attempts.retain(|attempt| !resolved.contains(&attempt.id));
        candidates.retain(|object| {
            !owned.contains(object)
                && (!examined.contains(object)
                    || attempts
                        .iter()
                        .any(|attempt| attempt.objects.contains(object)))
        });
        let settled = attempts.is_empty();
        let cleanup = if !candidates.is_empty() || !settled {
            ViewCleanupCheckpoint::AwaitingEvidence {
                creator,
                candidates,
                owned,
                receipts,
                attempts,
            }
        } else if !owned.is_empty() {
            ViewCleanupCheckpoint::AwaitingAuthority {
                creator,
                objects: owned,
                receipts,
            }
        } else {
            ViewCleanupCheckpoint::None
        };
        self.checkpoint_standalone_view_cleanup(standalone, cleanup)
            .await?;
        Ok(settled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::action::{RefreshOwner, RefreshTarget};
    use crate::Action;
    use regolith::sync::{Mutex, OnceCell};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Weak;
    use storage::corekv::{private::Sealed, Result as KvResult, Store, Txn};
    use storage::RegolithStore;

    /// Arms an owned refresh lease on the first read-only transaction recovery
    /// opens after it has resumed its unowned claims.
    struct OwnerOnBatchRead {
        inner: RegolithStore,
        db: Arc<OnceCell<Weak<DB>>>,
        held: Arc<Mutex<Option<ActionExecutionLease>>>,
        armed: Arc<AtomicBool>,
    }

    impl Sealed for OwnerOnBatchRead {}

    #[async_trait::async_trait]
    impl Store for OwnerOnBatchRead {
        fn crdts(&self) -> &storage::Crdts {
            self.inner.crdts()
        }

        async fn allocate(&self, key: &[u8], count: u64) -> KvResult<std::ops::Range<u64>> {
            self.inner.allocate(key, count).await
        }

        async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
            if readonly && self.armed.swap(false, Ordering::SeqCst) {
                let db = self
                    .db
                    .get()
                    .and_then(Weak::upgrade)
                    .expect("database is live");
                let lease = ActionExecutionLease::acquire(
                    Arc::clone(&db.active_actions),
                    "view-1",
                    Action::REFRESH_DATASTORE,
                    "",
                    Some(RefreshOwner {
                        root: 0,
                        generation: 0,
                        target: RefreshTarget::Collection,
                    }),
                )
                .unwrap();
                *self.held.lock().await = Some(lease);
            }
            self.inner.new_txn(readonly).await
        }

        async fn transact_retry(
            &self,
            options: storage::corekv::RetryOptions,
            attempt: storage::corekv::RetryAttempt,
        ) -> std::result::Result<
            storage::corekv::RetryAttemptValue,
            storage::corekv::RetryAttemptError,
        > {
            self.inner.transact_retry(options, attempt).await
        }

        async fn close(&self) -> KvResult<()> {
            self.inner.close().await
        }
    }

    /// Retiring a view deletes its batch's owner key so a replacement can
    /// start. Recovery of that landed old batch must acknowledge only itself,
    /// leaving the replacement's action record and owner key alone, and drop
    /// the cleanup evidence its successful registration no longer owes.
    #[test]
    fn a_retired_batch_keeps_a_replacements_action_and_drops_landed_cleanup() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            db.ensure_persisted_collection_short_id(&system, "view-1")
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            let replacement = db
                .register_action("view-1", Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            drop(replacement);

            let old_batch = 7u64;
            let replacement_batch = 9u64;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &replacement_batch.to_be_bytes())
                .await
                .unwrap();
            let cleanup = serde_json::json!({
                "AwaitingAuthority": {
                    "creator": "did:key:z6Mkview",
                    "objects": [{
                        "policy_id": "remote-policy",
                        "resource": "users",
                        "object_id": "view-1",
                    }],
                    "receipts": [],
                }
            });
            let attempt = serde_json::json!({
                "ids": ["view-1"],
                "phase": "Attempted",
                "cleanup": cleanup,
            });
            system
                .set(
                    &batch_key(old_batch),
                    &serde_json::to_vec(&attempt).unwrap(),
                )
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            // The replacement's record stays untouched, while the old retired
            // batch is acknowledged and its landed cleanup evidence is dropped.
            db.resume_view_actions().await.unwrap();

            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1, "{actions:?}");
            assert_eq!(actions[0].status, crate::ActionStatus::IN_PROGRESS);
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert_eq!(
                system.get(&owner_key("view-1")).await.unwrap().as_deref(),
                Some(&replacement_batch.to_be_bytes()[..])
            );
            assert!(system.get(&batch_key(old_batch)).await.unwrap().is_none());
            assert!(
                system.get(&cleanup_key(old_batch)).await.unwrap().is_none(),
                "a landed retired batch must not park ACP cleanup"
            );
            drop(system);
            txn.discard().unwrap();
        })
        .unwrap();
    }

    /// A landed AddView commit deletes its action record; when its view is
    /// retired before acknowledgment, recovery must still treat the outcome as
    /// landed and must not park ACP cleanup that stays owned by the view.
    #[test]
    fn a_landed_retired_batch_does_not_park_its_cleanup() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let batch_id = 7u64;
            let cleanup = serde_json::json!({
                "AwaitingAuthority": {
                    "creator": "did:key:z6Mkview",
                    "objects": [{
                        "policy_id": "remote-policy",
                        "resource": "users",
                        "object_id": "view-1",
                    }],
                    "receipts": [],
                }
            });
            let batch = serde_json::json!({
                "ids": ["view-1"],
                "phase": "Attempted",
                "cleanup": cleanup,
            });
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&batch_key(batch_id), &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            for _ in 0..2 {
                db.resume_view_actions().await.unwrap();
                let txn = db.new_txn(true).await.unwrap();
                let system = txn.systemstore().unwrap();
                assert!(system.get(&batch_key(batch_id)).await.unwrap().is_none());
                assert!(
                    system.get(&cleanup_key(batch_id)).await.unwrap().is_none(),
                    "a landed retired batch must not park ACP cleanup"
                );
                drop(system);
                txn.discard().unwrap();
            }
        })
        .unwrap();
    }

    /// A retired batch whose attempt never began has no action record; it is
    /// acknowledged as completed rather than reported as a missing unattempted
    /// action record.
    #[test]
    fn a_retired_no_attempt_batch_without_an_action_record_acknowledges() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let batch_id = 13u64;
            let replacement_batch = 14u64;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &replacement_batch.to_be_bytes())
                .await
                .unwrap();
            let batch = serde_json::json!({
                "ids": ["view-1"],
                "phase": "NoAttempt",
                "cleanup": "None",
            });
            system
                .set(&batch_key(batch_id), &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            db.resume_view_actions().await.unwrap();

            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(system.get(&batch_key(batch_id)).await.unwrap().is_none());
            assert_eq!(
                system.get(&owner_key("view-1")).await.unwrap().as_deref(),
                Some(&replacement_batch.to_be_bytes()[..])
            );
            drop(system);
            txn.discard().unwrap();
        })
        .unwrap();
    }

    /// A NoAttempt batch that still owns its action key with no record is an
    /// error; it must not be mistaken for a retired batch.
    #[test]
    fn a_no_attempt_batch_that_still_owns_its_action_key_errors() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let batch_id = 15u64;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &batch_id.to_be_bytes())
                .await
                .unwrap();
            let batch = serde_json::json!({
                "ids": ["view-1"],
                "phase": "NoAttempt",
                "cleanup": "None",
            });
            system
                .set(&batch_key(batch_id), &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            let error = db.resume_view_actions().await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("an unattempted view batch is missing its action records"),
                "{error}"
            );
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(system.get(&batch_key(batch_id)).await.unwrap().is_some());
            assert_eq!(
                system.get(&owner_key("view-1")).await.unwrap().as_deref(),
                Some(&batch_id.to_be_bytes()[..])
            );
            drop(system);
            txn.discard().unwrap();
        })
        .unwrap();
    }

    /// Recovery of a retired batch whose attempt never began must not be
    /// mistaken for an unattempted commit of the replacement's live record.
    #[test]
    fn a_retired_unattempted_batch_acknowledges_under_a_replacement_record() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            db.ensure_persisted_collection_short_id(&system, "view-1")
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            let replacement = db
                .register_action("view-1", Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            drop(replacement);

            let old_batch = 11u64;
            let replacement_batch = 12u64;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &replacement_batch.to_be_bytes())
                .await
                .unwrap();
            let batch = serde_json::json!({
                "ids": ["view-1"],
                "phase": "NoAttempt",
                "cleanup": "None",
            });
            system
                .set(&batch_key(old_batch), &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            db.resume_view_actions().await.unwrap();

            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1, "{actions:?}");
            assert_eq!(actions[0].status, crate::ActionStatus::IN_PROGRESS);
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert_eq!(
                system.get(&owner_key("view-1")).await.unwrap().as_deref(),
                Some(&replacement_batch.to_be_bytes()[..])
            );
            assert!(system.get(&batch_key(old_batch)).await.unwrap().is_none());
            drop(system);
            txn.discard().unwrap();
        })
        .unwrap();
    }

    /// When a replacement owns the action key, restoring missing records must
    /// not treat the retired recovery lease as the current claim and publish a
    /// completion event for the retired batch.
    #[test]
    fn a_replacement_owner_does_not_restore_completed_events_for_a_retired_batch() {
        workers::block_on(async {
            let mut db = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
            db.set_event_bus(Arc::new(events::ChannelBus::new()));
            let db = Arc::new(db);
            let mut events = db
                .event_bus()
                .unwrap()
                .subscribe(&[events::EventName::ActionExecution]);
            let old_batch = 17u64;
            let replacement_batch = 18u64;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &replacement_batch.to_be_bytes())
                .await
                .unwrap();
            let batch = serde_json::json!({
                "ids": ["view-1"],
                "phase": "Attempted",
                "cleanup": "None",
            });
            system
                .set(&batch_key(old_batch), &serde_json::to_vec(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            db.resume_view_actions().await.unwrap();

            assert!(
                events.try_recv().is_err(),
                "a retired batch must not publish completion when a replacement owns the key"
            );
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(system.get(&batch_key(old_batch)).await.unwrap().is_none());
            assert_eq!(
                system.get(&owner_key("view-1")).await.unwrap().as_deref(),
                Some(&replacement_batch.to_be_bytes()[..])
            );
            drop(system);
            txn.discard().unwrap();
        })
        .unwrap();
    }

    /// A live owner appearing after recovery resumed its unowned claims keeps
    /// the durable batch and owner keys untouched.
    #[test]
    fn a_live_owner_that_appears_during_recovery_keeps_the_batch_owed() {
        workers::block_on(async {
            let held = Arc::new(Mutex::new(None));
            let db_slot = Arc::new(OnceCell::new());
            let armed = Arc::new(AtomicBool::new(false));
            let store = OwnerOnBatchRead {
                inner: RegolithStore::in_memory().unwrap(),
                db: Arc::clone(&db_slot),
                held: Arc::clone(&held),
                armed: Arc::clone(&armed),
            };
            let db = Arc::new(DB::new(store).unwrap());
            db_slot.set(Arc::downgrade(&db)).ok().unwrap();

            let id = 7u64;
            let batch = Batch {
                ids: vec!["view-1".into()],
                subjects: Vec::new(),
                phase: Phase::Attempted,
                cleanup: ViewCleanupCheckpoint::None,
            };
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            system
                .set(&owner_key("view-1"), &id.to_be_bytes())
                .await
                .unwrap();
            system
                .set(&batch_key(id), &encode(&batch).unwrap())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();

            armed.store(true, Ordering::SeqCst);
            assert!(!db.recover_view_action_batch(id, batch).await.unwrap());
            assert!(held.lock().await.is_some());

            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            assert!(system.get(&owner_key("view-1")).await.unwrap().is_some());
            assert!(system.get(&batch_key(id)).await.unwrap().is_some());
            drop(system);
            txn.discard().unwrap();
            drop(held.lock().await.take());
            assert!(db.has_no_active_actions());
        })
        .unwrap();
    }
}
