//! Reconcile an uncertain view commit without recreating completed actions.

use std::sync::Arc;

use defra_core::{ActionExecution, ActionStatus};
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey, ActionStatusKey};

use super::{
    decode_status, stage_action_failure, view_recovery::batch_owns_action, ActionExecutionLease,
};
use crate::database::DB;
use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewActionOutcome {
    Completed,
    Failed,
    Busy,
}

impl DB {
    pub(crate) async fn reconcile_view_actions(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        reason: &str,
    ) -> Result<ViewActionOutcome> {
        self.reconcile_view_action_batch(actions, reason, false)
            .await
    }

    pub(super) async fn reconcile_view_action_batch(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        reason: &str,
        no_attempt: bool,
    ) -> Result<ViewActionOutcome> {
        if actions
            .iter()
            .any(|action| action.claim.overlaps_live_owner())
        {
            return Ok(ViewActionOutcome::Busy);
        }
        match self.any_action_record_exists(actions).await {
            Ok(false) if no_attempt => {
                if self.view_batch_is_retired(actions).await? {
                    return Ok(ViewActionOutcome::Completed);
                }
                return Err(crate::Error::Other(
                    "an unattempted view batch is missing its action records".into(),
                ));
            }
            Ok(false) => {
                if !self.restore_completed_view_actions(actions).await? {
                    return Ok(ViewActionOutcome::Busy);
                }
                return Ok(ViewActionOutcome::Completed);
            }
            Ok(true) => {}
            Err(error) => {
                tracing::warn!(%error, "view action observation failed; reconciling in a transaction");
            }
        }

        let claims = actions
            .iter()
            .map(|action| (action.claim.clone(), action.view_batch))
            .collect::<Vec<_>>();
        let reason = reason.to_owned();
        let bus = self.event_bus().cloned();
        let outcome = self
            .transact_db(move |txn| {
                let claims = claims.clone();
                let reason = reason.clone();
                let bus = bus.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    let mut pending = Vec::new();
                    let mut current_claims = 0;
                    for (claim, batch) in &claims {
                        if claim.overlaps_live_owner() {
                            return Ok(ReconcileStep::Busy);
                        }
                        if !claim.owner_is_current(&systemstore).await? {
                            // A retired refresh never settles the record of the
                            // replacement that owns this key now.
                            continue;
                        }
                        if let Some(batch) = batch {
                            if !batch_owns_action(&systemstore, &claim.key.collection_id, *batch)
                                .await?
                            {
                                // Retirement removed or replaced the batch's
                                // owner key. Recovery may acknowledge this
                                // batch, but must not settle the action record
                                // a replacement now owns.
                                continue;
                            }
                        }
                        if claim.overlaps_live_owner() {
                            return Ok(ReconcileStep::Busy);
                        }
                        current_claims += 1;
                        let key = &claim.key;
                        let status = ActionStatusKey::with_subject(
                            key.collection_id.to_string(),
                            key.action,
                            &key.subject,
                        );
                        let Some(raw_status) = systemstore.get(&status.bytes()).await? else {
                            continue;
                        };
                        pending.push((claim.clone(), *batch, raw_status));
                    }
                    // A live owner that appeared while reading keeps every
                    // claim's record untouched; the batch stays owed.
                    if claims.iter().any(|(claim, _)| claim.overlaps_live_owner()) {
                        return Ok(ReconcileStep::Busy);
                    }
                    let mut events = Vec::new();
                    for (claim, batch, raw_status) in pending {
                        let key = &claim.key;
                        let event_reason = if decode_status(&raw_status) == Some(ActionStatus::ERRORED) {
                            let reason_key = ActionReasonKey::new(key.collection_id.to_string(), key.action, &key.subject);
                            match systemstore.get(&reason_key.bytes()).await? {
                                Some(raw) => String::from_utf8(raw.to_vec()).map_err(|error| crate::Error::Serialization(error.to_string()))?,
                                None => reason.clone(),
                            }
                        } else {
                            stage_action_failure(
                                &systemstore,
                                &key.collection_id,
                                key.action,
                                &key.subject,
                                &reason,
                            )
                            .await?;
                            reason.clone()
                        };
                        systemstore
                            .delete(
                                &ActionProgressKey::new(
                                    key.collection_id.to_string(),
                                    key.action,
                                    &key.subject,
                                )
                                .bytes(),
                            )
                            .await?;
                        let event = ActionExecution {
                            collection_id: key.collection_id.to_string(),
                            action: key.action,
                            subject: key.subject.clone(),
                            status: ActionStatus::ERRORED,
                            reason: event_reason,
                            pending: None,
                        };
                        events.push((claim, batch, event));
                    }
                    let failed = !events.is_empty();
                    if !events.is_empty() && events.len() != current_claims {
                        return Err(crate::Error::Other(
                            "view action batch has only some of its action records; cannot determine the commit outcome".into(),
                        ));
                    }
                    if let Some(bus) = bus.filter(|_| failed) {
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            for (claim, batch, event) in events {
                                claim.publish_terminal(batch, bus.as_ref(), event);
                            }
                        })))?;
                    }
                    Ok(ReconcileStep::Failed(failed))
                })
            })
            .await?;
        match outcome {
            ReconcileStep::Busy => Ok(ViewActionOutcome::Busy),
            ReconcileStep::Failed(true) => Ok(ViewActionOutcome::Failed),
            ReconcileStep::Failed(false) => {
                if no_attempt {
                    if self.view_batch_is_retired(actions).await? {
                        return Ok(ViewActionOutcome::Completed);
                    }
                    return Err(crate::Error::Other(
                        "an unattempted view batch is missing its action records".into(),
                    ));
                }
                if !self.restore_completed_view_actions(actions).await? {
                    return Ok(ViewActionOutcome::Busy);
                }
                Ok(ViewActionOutcome::Completed)
            }
        }
    }

    /// True when none of `actions`' collection is still owned by their
    /// durable batch. Retirement deletes the owner key so a replacement can
    /// start; recovery must acknowledge the old batch without treating its
    /// missing action record as an unattempted commit.
    async fn view_batch_is_retired(&self, actions: &[ActionExecutionLease]) -> Result<bool> {
        let Some(batch) = actions.first().and_then(|action| action.view_batch) else {
            return Ok(false);
        };
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let mut owned = false;
        for action in actions {
            if action.view_batch == Some(batch)
                && batch_owns_action(&systemstore, action.collection_id(), batch).await?
            {
                owned = true;
                break;
            }
        }
        drop(systemstore);
        txn.discard()?;
        Ok(!owned)
    }

    async fn restore_completed_view_actions(
        &self,
        actions: &[ActionExecutionLease],
    ) -> Result<bool> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let mut current = Vec::new();
        let mut overlapping = false;
        for action in actions {
            if action.claim.overlaps_live_owner() {
                overlapping = true;
                break;
            }
            let owns_batch = match action.view_batch {
                Some(batch) => {
                    batch_owns_action(&systemstore, action.collection_id(), batch).await?
                }
                None => true,
            };
            if owns_batch && action.claim.owner_is_current(&systemstore).await? {
                current.push(action);
            }
        }
        drop(systemstore);
        txn.discard()?;
        if overlapping {
            return Ok(false);
        }
        if current
            .iter()
            .all(|action| action.claim.delivered(action.view_batch))
        {
            return Ok(true);
        }
        // An uncertain commit may have lost its cache-publication callback too.
        self.load_collections().await?;
        for action in current {
            self.publish_completed_action(action);
        }
        Ok(true)
    }
}

enum ReconcileStep {
    Busy,
    Failed(bool),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Action;
    use storage::RegolithStore;

    /// A live owner's lease keeps reconciliation from settling or acknowledging
    /// its batch, even when the batch's own unowned claims are otherwise
    /// current. The durable batch and owner keys stay owed.
    #[test]
    fn a_live_owner_keeps_reconcile_busy_and_leaves_the_batch() {
        workers::block_on(async {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let txn = db.new_txn(false).await.unwrap();
            db.ensure_persisted_collection_short_id(&txn.systemstore().unwrap(), "view-1")
                .await
                .unwrap();
            txn.commit().await.unwrap();

            let owned = db
                .register_action("view-1", Action::REFRESH_DATASTORE)
                .await
                .unwrap();
            let mut recovery = db
                .resume_action("view-1", Action::REFRESH_DATASTORE, "")
                .unwrap();
            let batch = 11u64;
            let txn = db.new_txn(false).await.unwrap();
            {
                let system = txn.systemstore().unwrap();
                db.stage_view_action_batch(&system, batch, std::slice::from_mut(&mut recovery))
                    .await
                    .unwrap();
            }
            txn.commit().await.unwrap();

            assert_eq!(
                db.reconcile_view_action_batch(&[recovery], "interrupted", false)
                    .await
                    .unwrap(),
                ViewActionOutcome::Busy
            );
            let actions = db.list_actions().await.unwrap();
            assert_eq!(actions.len(), 1, "{actions:?}");
            assert_eq!(actions[0].status, ActionStatus::IN_PROGRESS);
            let txn = db.new_txn(true).await.unwrap();
            let system = txn.systemstore().unwrap();
            let batch_key = [b"/view-outcome/batch/".as_slice(), &batch.to_be_bytes()].concat();
            assert!(system.get(&batch_key).await.unwrap().is_some());
            assert!(system
                .get(b"/view-outcome/owner/view-1")
                .await
                .unwrap()
                .is_some());
            drop(system);
            txn.discard().unwrap();
            drop(owned);
        })
        .unwrap();
    }
}
