//! Builds of stored views, started once the commit that asks for them lands
//! (`defra.view.atomic_materialization`). Each view's build runs as a task of
//! its own through the process's build queue: a request for a view whose
//! build runs queues one follow-up, or joins the follow-up already queued
//! (`defra.view.refresh.all_scope_follow_up`), and a caller that stops
//! waiting leaves the build to finish.

use std::sync::Arc;

use defra_core::thread_bounds::MaybeSend;

use schema::{CollectionSelector, CollectionVersion};
use storage::corekv::OnCommit;
use views::queue::Entry;
use views::switch_wait::SwitchWait;

use crate::database::action::{ActionExecutionLease, ViewActionOutcome, ViewCleanupCheckpoint};
use crate::database::spawn::spawn_reported;
use crate::error::{Error, Result};
use crate::txn::fence::CommitToken;
use crate::txn::LentTxn;

/// What registering builds started: the views to build and their actions,
/// and, by collection ID, the switches of those this node is a view-only
/// peer for.
type RegisteredBuilds = (
    Vec<CollectionVersion>,
    Vec<ActionExecutionLease>,
    Vec<(String, super::switch::StartedSwitch)>,
);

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

impl crate::database::DB {
    /// Builds each view `asks` names and returns once every build it started
    /// or joined has ended, with the first failure. The work runs as a task
    /// of its own, so a caller that stops waiting leaves it to finish. It
    /// takes each view's turn in collection ID order, so two requests never
    /// wait on each other, then registers every view's action in one
    /// transaction: if one cannot be registered, none is
    /// (`defra.view.atomic_materialization.actions`). A view that is no
    /// longer active and stored when its turn comes is skipped. Returns the
    /// switches it started or joined instead of building, on a view-only peer,
    /// which go on.
    pub(crate) async fn build_views(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        mut asks: Vec<BuildAsk>,
    ) -> Result<Vec<Arc<SwitchWait>>> {
        self.observe_view_sync().await;
        if asks.is_empty() {
            return Ok(Vec::new());
        }
        asks.sort_by(|a, b| a.collection_id.cmp(&b.collection_id));
        asks.dedup_by(|a, b| a.collection_id == b.collection_id);
        let db = self.clone();
        spawn_reported(self.pool(), "db::view_build", async move {
            db.take_turns_and_build(context, asks).await
        })
        .await
        .unwrap_or_else(|_| {
            Err(Error::Other(
                "the view build stopped before it ended".into(),
            ))
        })
    }

    async fn take_turns_and_build(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        asks: Vec<BuildAsk>,
    ) -> Result<Vec<Arc<SwitchWait>>> {
        let mut turns = Vec::new();
        let mut joined = Vec::new();
        for ask in &asks {
            match self.view_builds.enter(&ask.collection_id) {
                Entry::Join(ticket) => joined.push(ticket),
                Entry::Run(turn) | Entry::FollowUp(turn) => {
                    turn.wait().await;
                    turns.push((ask.collection_id.clone(), turn));
                }
            }
        }
        let result = self.run_view_builds(context, &turns).await;
        let outcome = result.as_ref().map(|_| ()).map_err(ToString::to_string);
        let mut switches = Vec::new();
        for (_, turn) in turns {
            switches.extend(turn.ticket().switch());
            turn.finish(outcome.clone());
        }
        let mut result = result;
        for ticket in joined {
            if let Err(error) = ticket.outcome().await {
                if result.is_ok() {
                    result = Err(Error::Other(error.to_string()));
                }
            }
            switches.extend(ticket.switch());
        }
        result.map(|()| switches)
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

    /// How many requests joined the follow-up build queued in this process
    /// for the view whose collection ID is `view`, or `None` when no
    /// follow-up is queued (`defra.view.refresh.all_scope_follow_up`).
    pub fn view_build_follow_up(&self, view: &str) -> Option<usize> {
        self.view_builds.follow_up_joins(view)
    }

    /// Starts the builds `asks` names once `txn` commits, and none if it is
    /// discarded or its commit fails (`proofs/tla/ViewTxnBuildStart.tla`).
    /// The commit returns once they end, or once its caller has stopped
    /// waiting ([`Self::beside_commit`]); a build that fails leaves its action
    /// errored and never fails the commit, which stands.
    pub(crate) fn build_views_on_commit(
        self: &Arc<Self>,
        txn: &LentTxn,
        asks: Vec<BuildAsk>,
    ) -> Result<()> {
        let db = self.clone();
        let commit = txn.commit_token();
        txn.on_commit(OnCommit::Async(Box::new(move || {
            Box::pin(async move {
                let build = db.clone();
                db.beside_commit(commit.load_clone(), "db::view_build_start", async move {
                    if let Err(error) = build.build_views(None, asks).await {
                        tracing::warn!(%error, "a view build the transaction asked for failed");
                    }
                })
                .await;
            })
        })))
    }

    /// Runs `work`, which a commit's callback starts, as a task of its own,
    /// and returns once it ends or, if sooner, once the caller of `commit` has
    /// stopped waiting. `work` begins ordinary transactions, which wait until
    /// a commit whose caller left is over, so such a commit must not wait for
    /// it (`proofs/tla/PostCommitBuild.tla`).
    pub(crate) async fn beside_commit<F>(
        &self,
        commit: Option<CommitToken>,
        name: &'static str,
        work: F,
    ) where
        F: std::future::Future<Output = ()> + MaybeSend + 'static,
    {
        let ended = spawn_reported(self.pool(), name, work);
        match commit {
            Some(commit) => {
                let left = std::pin::pin!(commit.caller_left());
                futures::future::select(ended, left).await;
            }
            None => {
                let _ = ended.await;
            }
        }
    }

    /// Builds every active stored view that owes one after a commit changed
    /// definitions: an activation of a definition it does not serve, or a
    /// change of its storage to another stored one (`defra.view.generation.activation`,
    /// `defra.view.settings.storage.change`). Each view is built and switched on
    /// its own (`defra.view.generation.failed_build`). Returns once they end.
    pub(crate) async fn build_owed_views(self: &Arc<Self>) {
        self.build_owed_views_after(false).await;
    }

    /// Builds the views that owe a build at open, as a job of its own: a build a
    /// restart interrupted is owed again from the start, and so is a committed
    /// build that no process started.
    pub fn start_owed_view_builds(self: &Arc<Self>) {
        let db = self.clone();
        crate::database::spawn::spawn_task(self.pool(), "db::view_build_resume", async move {
            db.build_owed_views_after(true).await;
        });
    }

    async fn build_owed_views_after(self: &Arc<Self>, restart: bool) {
        // The commit may have changed which views sync, whether or not one
        // owes a build.
        self.observe_view_sync().await;
        let asks = match self.owed_view_builds(restart).await {
            Ok(asks) => asks,
            Err(error) => {
                tracing::warn!(%error, "could not read which views owe a build");
                return;
            }
        };
        // Each view alone, so one that cannot be built keeps no other on its
        // old output (`proofs/tla/ViewOwedBuilds.tla`).
        for ask in asks {
            let view = ask.collection_id.clone();
            if let Err(error) = self.build_views(None, vec![ask]).await {
                tracing::warn!(%view, %error, "a view build an activation or a storage change started failed");
            }
        }
        self.settle_view_switches().await;
    }

    /// The views that owe a build. A running build an activation or a patch
    /// fenced is abandoned in the queue on the way, so the build owed next
    /// need not wait for it.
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
            let systemstore = txn.systemstore()?;
            let mut owed = Vec::new();
            for view in &views {
                let generation =
                    crate::database::action::refresh_generation(&systemstore, &view.collection_id)
                        .await?;
                self.view_builds.abandon_fenced(
                    &view.collection_id,
                    &view.version_id,
                    generation,
                    |fenced| abandoned_for(view, fenced).to_string(),
                );
                let record = views::generation::read_record(&headstore, view.root_id).await?;
                if restart && Self::resumes_switch(&systemstore, view, &record).await? {
                    continue;
                }
                // A committed build no process started (an explicit
                // RefreshViews whose start a stop or a failure lost) leaves
                // only its record: at a restart that record owes the build.
                let unstarted = restart
                    && crate::database::action::has_unstarted_build_record(
                        &systemstore,
                        &view.collection_id,
                    )
                    .await?;
                let formed =
                    views::tree::serves_form(&headstore, view.root_id, &record, view.view_storage)
                        .await?;
                if unstarted
                    || views::generation::owes_build(&record, &view.version_id, formed, restart)
                {
                    owed.push(BuildAsk::of(view));
                }
            }
            Ok::<_, Error>(owed)
        }
        .await;
        let _ = txn.discard();
        owed
    }

    /// The builds of the views `ids` names: registers their actions, fills a
    /// new generation of each a page per transaction, and switches them with
    /// the actions' outcome. Each view is resolved again here, so a build
    /// that waited runs the definition active now. A view this node is a
    /// view-only peer for starts a switch instead, in the transaction that
    /// registers the actions, and runs nothing here
    /// (`defra.view.sync.view_only.role`).
    async fn run_view_builds(
        self: &Arc<Self>,
        context: Option<defra_core::RequestContext>,
        turns: &[(String, views::queue::Turn)],
    ) -> Result<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = turns.iter().map(|(id, _)| id.clone()).collect();
        let (targets, actions, switches) =
            match self.register_build_actions(context.as_ref(), &ids).await {
                Ok(registered) => registered,
                Err(error) => {
                    self.fail_unregistered_builds(&ids, &error.to_string())
                        .await;
                    return Err(error);
                }
            };
        for (view, switch) in switches {
            let turn = turns.iter().find(|(id, _)| *id == view);
            if let (Some((_, turn)), Some(switch)) = (turn, switch.get()) {
                turn.switched(Arc::clone(switch));
            }
        }
        for action in &actions {
            let turn = turns.iter().find(|(id, _)| id == action.collection_id());
            if let (Some((_, turn)), Some(generation)) = (turn, action.refresh_generation()) {
                turn.fence(action.subject(), generation);
            }
        }
        self.publish_refresh_actions(&actions).await;
        if targets.is_empty() {
            return Ok(());
        }
        let checkpoint = self
            .checkpoint_view_action_attempt(&actions, true, ViewCleanupCheckpoint::None)
            .await;
        let actions = Arc::new(actions);
        let result = match checkpoint {
            Ok(()) => {
                Box::pin(self.paged_refresh(context, Arc::new(targets), actions.clone())).await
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

    /// Marks errored the build records of `ids` that a committed `AddView` or
    /// explicit `RefreshViews` left `IN_PROGRESS` when registering their
    /// builds failed, so none stays running with nothing to finish it
    /// (`defra.view.status.build_action`). A view whose follow-up is queued
    /// is left to it, and so is one a live lease holds.
    async fn fail_unregistered_builds(self: &Arc<Self>, ids: &[String], reason: &str) {
        let ids: Arc<Vec<String>> = Arc::new(
            ids.iter()
                .filter(|id| {
                    !self.view_builds.has_follow_up(id)
                        && !self.action_claim_is_busy(id, crate::Action::REFRESH_DATASTORE, "")
                })
                .cloned()
                .collect(),
        );
        if ids.is_empty() {
            return;
        }
        let reason: Arc<str> = reason.into();
        let failed = self
            .transact_db(move |txn| {
                let ids = ids.clone();
                let reason = reason.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    for id in ids.iter() {
                        crate::database::action::fail_unregistered_build_record(
                            &systemstore,
                            id,
                            &reason,
                        )
                        .await?;
                    }
                    Ok::<_, Error>(())
                })
            })
            .await;
        if let Err(error) = failed {
            tracing::warn!(%error, "a view build whose registration failed could not be marked errored");
        }
    }

    async fn register_build_actions(
        self: &Arc<Self>,
        context: Option<&defra_core::RequestContext>,
        ids: &[String],
    ) -> Result<RegisteredBuilds> {
        let batch = self.allocate_view_action_batch().await?;
        let db = self.clone();
        let context = context.cloned();
        let ids = Arc::new(ids.to_vec());
        self.transact_db_with_txn(move |txn| {
            let db = db.clone();
            let context = context.clone();
            let ids = ids.clone();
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
                        ids.contains(&view.collection_id)
                            && view.is_active
                            && crate::is_refreshable_view(view)
                    })
                    .collect();
                let systemstore = txn.systemstore()?;
                for id in ids.iter() {
                    if !targets.iter().any(|view| &view.collection_id == id) {
                        crate::database::action::drop_unbuilt_refresh_record(&systemstore, id)
                            .await?;
                    }
                }
                let (targets, view_only) = db.split_by_role(txn, targets).await?;
                let mut switches = Vec::with_capacity(view_only.len());
                for view in &view_only {
                    let switch = db.start_view_switch(txn, view).await?;
                    switches.push((view.collection_id.clone(), switch));
                }
                let mut actions = Vec::with_capacity(targets.len());
                for view in &targets {
                    actions.push(db.stage_view_refresh(&systemstore, view).await?);
                }
                if !actions.is_empty() {
                    db.stage_view_action_batch(&systemstore, batch, &mut actions)
                        .await?;
                }
                Ok::<_, Error>((targets, actions, switches))
            })
        })
        .await
    }
}

/// Why a build of the definition `built` was abandoned, given `active`, the
/// view's active version since: by an activation when that is another
/// definition, else by a change of the view's storage.
pub(super) fn abandoned_for(active: &CollectionVersion, built: &str) -> views::Error {
    let reason = if active.version_id == built {
        views::AbandonReason::Storage(active.view_storage)
    } else {
        views::AbandonReason::Activated(active.version_id.clone())
    };
    views::Error::Abandoned {
        view: active.name.clone(),
        reason,
    }
}
