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
use crate::txn::{RegisteredAcpObject, ViewRegistrationIntent};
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

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Phase {
    NoAttempt,
    Attempted,
}

#[derive(Serialize, Deserialize)]
struct Batch {
    ids: Vec<String>,
    phase: Phase,
    cleanup: ViewCleanupCheckpoint,
}

fn batch_key(id: u64) -> Vec<u8> {
    [BATCH_PREFIX, &id.to_be_bytes()].concat()
}

fn owner_key(collection: &str) -> Vec<u8> {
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

impl<S> DB<S>
where
    S: Store + 'static,
{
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
        let batch = Batch {
            ids,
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
        let mut actions = Vec::new();
        for collection in &batch.ids {
            match self.resume_action(collection, crate::Action::REFRESH_DATASTORE, "") {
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
        let park_cleanup = outcome == ViewActionOutcome::Failed;
        if park_cleanup
            && !self
                .recover_bound_view_registrations(Some(&actions), None, current.cleanup)
                .await?
        {
            return Ok(false);
        }
        self.acknowledge_view_action_batch(&actions, park_cleanup)
            .await?;
        Ok(true)
    }

    async fn recover_bound_view_registrations(
        self: &Arc<Self>,
        actions: Option<&[ActionExecutionLease]>,
        standalone: Option<u64>,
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
        let mut unbound = RapidHashSet::default();
        for attempt in &mut attempts {
            examined.extend(attempt.objects.iter().cloned());
            match provider.view_registration_outcome(attempt.id).await? {
                acp::ViewRegistrationLookup::Pending => {}
                acp::ViewRegistrationLookup::Unbound => {
                    resolved.insert(attempt.id);
                    if attempt.handoff.is_none() {
                        // Absence on the current worker does not prove an earlier worker did nothing.
                        unbound.extend(attempt.objects.iter().cloned());
                    }
                }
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
        attempts.retain(|attempt| !resolved.contains(&attempt.id));
        self.checkpoint_view_registration(
            actions,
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
        attempts.retain(|attempt| !resolved.contains(&attempt.id));
        candidates.retain(|object| {
            !owned.contains(object)
                && (unbound.contains(object)
                    || !examined.contains(object)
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
        self.checkpoint_view_registration(actions, standalone, cleanup)
            .await?;
        Ok(settled)
    }
}
