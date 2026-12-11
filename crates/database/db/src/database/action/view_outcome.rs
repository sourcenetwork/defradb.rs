//! Reconcile an uncertain view commit without recreating completed actions.

use std::sync::Arc;

use defra_core::{ActionExecution, ActionStatus};
use storage::corekv::{Key, OnCommit, Store};
use storage::keys::systemstore::{ActionProgressKey, ActionStatusKey};

use super::{stage_action_failure, ActionExecutionLease};
use crate::database::DB;
use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewActionOutcome {
    Completed,
    Failed,
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    pub(crate) async fn reconcile_view_actions(
        self: &Arc<Self>,
        actions: &[ActionExecutionLease],
        reason: &str,
    ) -> Result<ViewActionOutcome> {
        match self.any_action_record_exists(actions).await {
            Ok(false) => {
                self.restore_completed_view_actions(actions).await?;
                return Ok(ViewActionOutcome::Completed);
            }
            Ok(true) => {}
            Err(error) => {
                tracing::warn!(%error, "view action observation failed; reconciling in a transaction");
            }
        }

        let keys = actions
            .iter()
            .map(|action| action.key.clone())
            .collect::<Vec<_>>();
        let reason = reason.to_owned();
        let bus = self.event_bus().cloned();
        let failed = self
            .transact_db(move |txn| {
                let keys = keys.clone();
                let reason = reason.clone();
                let bus = bus.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    let mut events = Vec::new();
                    for key in keys {
                        let status = ActionStatusKey::with_subject(
                            &key.collection_id,
                            key.action,
                            &key.subject,
                        );
                        if systemstore.get(&status.bytes()).await?.is_none() {
                            continue;
                        }
                        stage_action_failure(
                            &systemstore,
                            &key.collection_id,
                            key.action,
                            &key.subject,
                            &reason,
                        )
                        .await?;
                        systemstore
                            .delete(
                                &ActionProgressKey::new(
                                    &key.collection_id,
                                    key.action,
                                    &key.subject,
                                )
                                .bytes(),
                            )
                            .await?;
                        events.push(ActionExecution {
                            collection_id: key.collection_id,
                            action: key.action,
                            subject: key.subject,
                            status: ActionStatus::ERRORED,
                            reason: reason.clone(),
                            pending: None,
                        });
                    }
                    let failed = !events.is_empty();
                    if let Some(bus) = bus.filter(|_| failed) {
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            for event in events {
                                bus.publish(events::Message::action_execution(event));
                            }
                        })))?;
                    }
                    Ok(failed)
                })
            })
            .await?;
        Ok(if failed {
            ViewActionOutcome::Failed
        } else {
            self.restore_completed_view_actions(actions).await?;
            ViewActionOutcome::Completed
        })
    }

    async fn restore_completed_view_actions(&self, actions: &[ActionExecutionLease]) -> Result<()> {
        // An uncertain commit may have lost its cache-publication callback too.
        self.load_collections().await?;
        for action in actions {
            self.publish_completed_action(action);
        }
        Ok(())
    }
}
