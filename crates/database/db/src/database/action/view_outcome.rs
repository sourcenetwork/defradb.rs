//! Reconcile an uncertain view commit without recreating completed actions.

use std::sync::Arc;

use defra_core::{ActionExecution, ActionStatus};
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey, ActionStatusKey};

use super::{decode_status, stage_action_failure, ActionExecutionLease};
use crate::database::DB;
use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewActionOutcome {
    Completed,
    Failed,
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
        match self.any_action_record_exists(actions).await {
            Ok(false) if no_attempt => {
                return Err(crate::Error::Other(
                    "an unattempted view batch is missing its action records".into(),
                ));
            }
            Ok(false) => {
                self.restore_completed_view_actions(actions).await?;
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
        let failed = self
            .transact_db(move |txn| {
                let claims = claims.clone();
                let reason = reason.clone();
                let bus = bus.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    let mut events = Vec::new();
                    let mut current_claims = 0;
                    for (claim, batch) in claims {
                        let key = &claim.key;
                        if !claim.owner_is_current(&systemstore).await?
                            || claim.overlaps_live_owner()
                        {
                            // A retired refresh never settles the record of the
                            // replacement that owns this key now, and recovery
                            // never settles over a live request's lease.
                            continue;
                        }
                        current_claims += 1;
                        let status = ActionStatusKey::with_subject(
                            key.collection_id.to_string(),
                            key.action,
                            &key.subject,
                        );
                        let Some(raw_status) = systemstore.get(&status.bytes()).await? else {
                            continue;
                        };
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
                    Ok(failed)
                })
            })
            .await?;
        Ok(if failed {
            ViewActionOutcome::Failed
        } else if no_attempt {
            return Err(crate::Error::Other(
                "an unattempted view batch is missing its action records".into(),
            ));
        } else {
            self.restore_completed_view_actions(actions).await?;
            ViewActionOutcome::Completed
        })
    }

    async fn restore_completed_view_actions(&self, actions: &[ActionExecutionLease]) -> Result<()> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let mut current = Vec::new();
        for action in actions {
            if action.claim.owner_is_current(&systemstore).await?
                && !action.claim.overlaps_live_owner()
            {
                current.push(action);
            }
        }
        drop(systemstore);
        txn.discard()?;
        if current
            .iter()
            .all(|action| action.claim.delivered(action.view_batch))
        {
            return Ok(());
        }
        // An uncertain commit may have lost its cache-publication callback too.
        self.load_collections().await?;
        for action in current {
            self.publish_completed_action(action);
        }
        Ok(())
    }
}
