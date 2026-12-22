//! Builds of stored views, started once the commit that asks for them lands
//! (`defra.view.atomic_materialization`). Each view's build runs as a task of
//! its own through the process's build queue: a request for a view whose
//! build runs queues one follow-up, or joins the follow-up already queued
//! (`defra.view.refresh.all_scope_follow_up`), and a caller that stops
//! waiting leaves the build to finish.

use std::sync::Arc;

use schema::{CollectionSelector, CollectionVersion};
use storage::corekv::OnCommit;
use views::queue::Entry;

use crate::database::action::{ActionExecutionLease, ViewActionOutcome, ViewCleanupCheckpoint};
use crate::database::spawn::spawn_reported;
use crate::error::{Error, Result};
use crate::txn::LentTxn;

/// A stored view a build is asked for, by its collection ID.
#[derive(Clone, Debug)]
pub(crate) struct BuildAsk {
    collection_id: String,
}

impl BuildAsk {
    pub(crate) fn of(view: &CollectionVersion) -> Self {
        Self {
            collection_id: view.collection_id.clone(),
        }
    }
}

/// What a caller waits on for one view's build.
enum Waited {
    Own(futures::channel::oneshot::Receiver<Result<()>>),
    Joined(Arc<views::queue::Ticket>),
}

impl crate::database::DB {
    /// Builds each view `asks` names and returns once every build it started
    /// or joined has ended, with the first failure. A view that is no longer
    /// active and stored by the time its build starts is skipped.
    pub(crate) async fn build_views(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        asks: Vec<BuildAsk>,
    ) -> Result<()> {
        let mut waits = Vec::with_capacity(asks.len());
        for ask in asks {
            match self.view_builds.enter(&ask.collection_id) {
                Entry::Join(ticket) => waits.push(Waited::Joined(ticket)),
                Entry::Run(turn) | Entry::FollowUp(turn) => {
                    let db = self.clone();
                    let context = context.clone();
                    let outcome = spawn_reported(self.pool(), "db::view_build", async move {
                        turn.wait().await;
                        let result = db.run_view_build(context, &ask.collection_id).await;
                        turn.finish(result.as_ref().map(|_| ()).map_err(ToString::to_string));
                        result
                    });
                    waits.push(Waited::Own(outcome));
                }
            }
        }
        let mut failure = None;
        for waited in waits {
            let result = match waited {
                Waited::Own(outcome) => outcome.await.unwrap_or_else(|_| {
                    Err(Error::Other(
                        "the view build stopped before it ended".into(),
                    ))
                }),
                Waited::Joined(ticket) => ticket.outcome().await.map_err(Error::Other),
            };
            if let Err(error) = result {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// The stored views of `requested` that are now active, by name: the
    /// views an `AddView` whose commit answered indeterminate landed.
    pub(crate) fn landed_views(&self, requested: &[CollectionVersion]) -> Vec<BuildAsk> {
        self.get_all_active_collections_internal()
            .unwrap_or_default()
            .iter()
            .filter(|view| {
                crate::is_refreshable_view(view)
                    && requested.iter().any(|asked| asked.name == view.name)
            })
            .map(BuildAsk::of)
            .collect()
    }

    /// Starts the builds `asks` names once `txn` commits, and none if it is
    /// discarded or its commit fails (`proofs/tla/ViewTxnBuildStart.tla`).
    /// The commit returns once they end; a build that fails leaves its action
    /// errored and never fails the commit, which stands.
    pub(crate) fn build_views_on_commit(
        self: &Arc<Self>,
        txn: &LentTxn,
        asks: Vec<BuildAsk>,
    ) -> Result<()> {
        if asks.is_empty() {
            return Ok(());
        }
        let db = self.clone();
        txn.on_commit(OnCommit::Async(Box::new(move || {
            Box::pin(async move {
                if let Err(error) = db.build_views(None, asks).await {
                    tracing::warn!(%error, "a view build the transaction asked for failed");
                }
            })
        })))
    }

    /// Builds every active stored view that owes one after a commit changed
    /// definitions: an activation of a definition it does not serve, or a
    /// change of its storage from `OnDemand` (`defra.view.generation.activation`,
    /// `defra.view.settings.storage.change`). Returns once they end.
    pub(crate) async fn build_owed_views(self: &Arc<Self>) {
        self.build_owed_views_after(false).await;
    }

    /// [`Self::build_owed_views`] at open, as a job of its own: a build a
    /// restart interrupted is owed again from the start.
    pub fn start_owed_view_builds(self: &Arc<Self>) {
        let db = self.clone();
        crate::database::spawn::spawn_task(self.pool(), "db::view_build_resume", async move {
            db.build_owed_views_after(true).await;
        });
    }

    async fn build_owed_views_after(self: &Arc<Self>, restart: bool) {
        let asks = match self.owed_view_builds(restart).await {
            Ok(asks) => asks,
            Err(error) => {
                tracing::warn!(%error, "could not read which views owe a build");
                return;
            }
        };
        if let Err(error) = self.build_views(None, asks).await {
            tracing::warn!(%error, "a view build an activation or a storage change started failed");
        }
    }

    async fn owed_view_builds(&self, restart: bool) -> Result<Vec<BuildAsk>> {
        let views: Vec<_> = self
            .get_all_active_collections_internal()?
            .into_iter()
            .filter(|view| view.query.is_some() && crate::is_refreshable_view(view))
            .collect();
        if views.is_empty() {
            return Ok(Vec::new());
        }
        let txn = self.new_txn(true).await?;
        let owed = async {
            let headstore = txn.headstore()?;
            let mut owed = Vec::new();
            for view in &views {
                let record = views::generation::read_record(&headstore, view.root_id).await?;
                if views::generation::owes_build(&record, &view.version_id, restart) {
                    owed.push(BuildAsk::of(view));
                }
            }
            Ok::<_, Error>(owed)
        }
        .await;
        let _ = txn.discard();
        owed
    }

    /// One view's build: registers its action, fills a new generation a page
    /// per transaction, and switches the view to it with the action's
    /// outcome. The view is resolved again at its start, so a build that
    /// waited runs the definition active then.
    async fn run_view_build(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        collection_id: &str,
    ) -> Result<()> {
        let (targets, actions) = self
            .register_build_action(context.as_ref(), collection_id)
            .await?;
        if targets.is_empty() {
            return Ok(());
        }
        let checkpoint = self
            .checkpoint_view_action_attempt(&actions, true, ViewCleanupCheckpoint::None)
            .await;
        let actions = Arc::new(actions);
        let result = match checkpoint {
            Ok(()) => {
                self.paged_refresh(context, Arc::new(targets), actions.clone())
                    .await
            }
            Err(error) => Err(error),
        };
        let actions = Arc::into_inner(actions).expect("view build released its actions");
        if let Err(error) = &result {
            match self
                .reconcile_view_actions(&actions, &error.to_string())
                .await
            {
                Ok(ViewActionOutcome::Busy) => {}
                Ok(_) => self.finish_view_action_batch(&actions, false).await,
                Err(action_error) => {
                    tracing::error!(error = %action_error, "view build action outcome could not be reconciled")
                }
            }
        } else {
            self.finish_view_action_batch(&actions, false).await;
        }
        result
    }

    async fn register_build_action(
        self: &Arc<Self>,
        context: Option<&defra_core::RequestContext>,
        collection_id: &str,
    ) -> Result<(Vec<CollectionVersion>, Vec<ActionExecutionLease>)> {
        let batch = self.allocate_view_action_batch().await?;
        let db = self.clone();
        let context = context.cloned();
        let collection_id = collection_id.to_owned();
        let (targets, actions) = self
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let context = context.clone();
                let collection_id = collection_id.clone();
                Box::pin(async move {
                    if let Some(context) = &context {
                        db.check_node_access_in_txn(
                            context,
                            txn.acpstore()?,
                            acp::nac::NodePermission::ViewRefresh,
                        )
                        .await?;
                    }
                    let targets: Vec<CollectionVersion> = db
                        .refresh_collections(txn, &CollectionSelector::default())
                        .await?
                        .into_iter()
                        .filter(|view| {
                            view.collection_id == collection_id
                                && view.is_active
                                && crate::is_refreshable_view(view)
                        })
                        .collect();
                    let systemstore = txn.systemstore()?;
                    let mut actions = Vec::with_capacity(targets.len());
                    for view in &targets {
                        actions.push(db.stage_view_refresh(&systemstore, view).await?);
                    }
                    if !actions.is_empty() {
                        db.stage_view_action_batch(&systemstore, batch, &mut actions)
                            .await?;
                    }
                    Ok::<_, Error>((targets, actions))
                })
            })
            .await?;
        self.publish_refresh_actions(&actions).await;
        Ok((targets, actions))
    }
}
