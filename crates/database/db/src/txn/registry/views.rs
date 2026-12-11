//! View statements on an explicit transaction or a retried autocommit attempt.

use super::*;
use acp::nac::NodePermission;
use futures::channel::oneshot;
use query::error::QueryError;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use std::sync::atomic::{AtomicBool, Ordering};
use storage::corekv::OnCommit;

use crate::database::action::ActionExecutionLease;
use crate::database::spawn::{spawn_reported, spawn_task};
use crate::downsample::BootstrapInputs;
use crate::txn::{DbTxn, LentTxn, OwedAcpRegistration, RegisteredAcpObject};

struct RegistrationCleanup<S>
where
    S: Store + 'static,
{
    armed: bool,
    commit_started: Arc<AtomicBool>,
    db: Arc<DB<S>>,
    context: RequestContext,
    creator: Option<identity::Did>,
    objects: Vec<RegisteredAcpObject>,
    actions: Option<Arc<Vec<ActionExecutionLease>>>,
}

struct AddViewAttempt<'attempt> {
    context: &'attempt RequestContext,
    collections: Vec<CollectionVersion>,
    creator: Option<identity::Did>,
    bootstrap: Option<BootstrapInputs>,
    registered: Vec<Vec<CollectionVersion>>,
    actions: Option<Arc<Vec<ActionExecutionLease>>>,
    commit_started: Arc<AtomicBool>,
}

impl<S> RegistrationCleanup<S>
where
    S: Store + 'static,
{
    fn new(
        commit_started: Arc<AtomicBool>,
        db: Arc<DB<S>>,
        context: &RequestContext,
        creator: Option<identity::Did>,
    ) -> Self {
        Self {
            armed: true,
            commit_started,
            db,
            context: context.clone(),
            creator,
            objects: Vec::new(),
            actions: None,
        }
    }

    fn update(&mut self, objects: Vec<RegisteredAcpObject>) {
        self.objects = objects;
    }

    fn update_actions(&mut self, actions: Arc<Vec<ActionExecutionLease>>) {
        self.actions = Some(actions);
    }

    fn disarm(&mut self) {
        self.armed = false;
        self.actions = None;
    }

    /// Take what this request still owes, leaving the guard nothing to do:
    /// from here the caller owns the cleanup.
    fn take_owed(
        &mut self,
    ) -> (
        Option<identity::Did>,
        Vec<RegisteredAcpObject>,
        Option<Arc<Vec<ActionExecutionLease>>>,
    ) {
        self.armed = false;
        (
            self.creator.take(),
            std::mem::take(&mut self.objects),
            self.actions.take(),
        )
    }

    /// Hand what this request still owes to a task that outlives it, and
    /// disarm: the guard must not also settle it. `None` when nothing is
    /// owed. The receiver answers once the task's work is done; a caller
    /// that goes away first does not stop it.
    fn settle_detached(&mut self, outcome: AbandonedActions) -> Option<oneshot::Receiver<()>> {
        if !self.armed {
            return None;
        }
        let (creator, objects, actions) = self.take_owed();
        if actions.is_none() && (objects.is_empty() || creator.is_none()) {
            return None;
        }
        let db = Arc::clone(&self.db);
        let context = self.context.clone();
        let pool_db = Arc::clone(&db);
        Some(spawn_reported(
            pool_db.pool(),
            "db::view_registration_cleanup",
            settle_uncommitted_view(db, context, creator, objects, actions, outcome),
        ))
    }
}

/// What became of an AddView that never committed, as far as its cleanup is
/// concerned.
enum AbandonedActions {
    /// It ended for certain with this error: its refresh actions are failed
    /// with that reason.
    Failed(String),
    /// It was cancelled before its outcome was known as a failure: its
    /// refresh actions are cleared.
    Cancelled,
}

/// Settle what an AddView that did not commit still owes. It runs under an
/// owner that outlives the request, so a cancelled request's registrations
/// and actions are still settled.
async fn settle_uncommitted_view<S>(
    db: Arc<DB<S>>,
    context: RequestContext,
    creator: Option<identity::Did>,
    objects: Vec<RegisteredAcpObject>,
    actions: Option<Arc<Vec<ActionExecutionLease>>>,
    outcome: AbandonedActions,
) where
    S: Store + 'static,
{
    if let Some(actions) = actions {
        match outcome {
            AbandonedActions::Failed(reason) => {
                let actions = Arc::into_inner(actions)
                    .expect("an ended AddView owns its refresh actions alone");
                for action in actions {
                    if let Err(error) = db.fail_action_retrying(action, &reason).await {
                        tracing::error!(error = %error, "Failed to record AddView refresh action error");
                    }
                }
            }
            AbandonedActions::Cancelled => {
                for action in actions.iter() {
                    if let Err(error) = db
                        .clear_action_retrying(
                            action.collection_id(),
                            action.action(),
                            action.subject(),
                        )
                        .await
                    {
                        tracing::error!(%error, "Failed to clear a cancelled AddView refresh action");
                    }
                }
            }
        }
    }
    if let Some(creator) = creator {
        db.abandon_view_acp_registrations(&context, &creator, objects)
            .await;
    }
}

impl<S> Drop for RegistrationCleanup<S>
where
    S: Store + 'static,
{
    fn drop(&mut self) {
        // An attempt whose commit has begun may land: nothing it registered
        // is undone and no action it announced is failed.
        if self.commit_started.load(Ordering::Acquire) {
            self.armed = false;
            return;
        }
        // The request went away before it could settle: the task owns the
        // work now, and its receiver is dropped with nobody waiting.
        let _ = self.settle_detached(AbandonedActions::Cancelled);
    }
}

impl<S> DbTransactionRegistry<S>
where
    S: Store + 'static,
{
    pub(crate) async fn add_view_collections(
        &self,
        context: &RequestContext,
        collections: Vec<CollectionVersion>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        let bootstrap = collections
            .iter()
            .any(|col| col.downsample_interval.is_some())
            .then(BootstrapInputs::new);
        let commit_started = Arc::new(AtomicBool::new(false));
        let mut cleanup = RegistrationCleanup::new(
            Arc::clone(&commit_started),
            Arc::clone(&self.db),
            context,
            creator.clone(),
        );
        let mut registered = Vec::new();
        let mut registered_objects = Vec::new();
        let mut actions = None;
        let result = loop {
            let result = self
                .add_view_attempt(AddViewAttempt {
                    context,
                    collections: collections.clone(),
                    creator: creator.clone(),
                    bootstrap: bootstrap.clone(),
                    registered: registered.clone(),
                    actions: actions.clone(),
                    commit_started: Arc::clone(&commit_started),
                })
                .await;
            match result {
                Err(Error::ViewRefreshActionInput(ids)) => {
                    // The start records are committed before the gate waits,
                    // and the caller may drop this AddView from the first
                    // suspension on: the guard owns the leases before then,
                    // so a drop still fails or clears every refresh it
                    // announced.
                    match self.db.stage_refresh_action_starts(&ids).await {
                        Ok(leases) => {
                            let leases = Arc::new(leases);
                            cleanup.update_actions(Arc::clone(&leases));
                            self.db.wait_action_start_gate(&leases).await;
                            actions = Some(leases);
                        }
                        Err(error) => break Err(Error::ViewBuild(Box::new(error))),
                    }
                }
                Err(Error::ViewCollectionAcpInput(schemas)) => {
                    let (Some(provider), Some(creator)) = (self.db.document_acp(), creator.clone())
                    else {
                        break Err(Error::Other(
                            "view registration requires a document ACP provider and a creator"
                                .into(),
                        ));
                    };
                    // The provider call runs under an owner that outlasts this
                    // request. A drop while it is out fails the request but
                    // not the registration; the owner then settles what it
                    // confirmed, because nobody else will. The owner keeps
                    // what it confirmed until this request has put it in the
                    // guard: an answer sent and dropped unread would otherwise
                    // leave the objects with no owner at all.
                    let registration = OwedAcpRegistration::new(
                        context,
                        provider.clone(),
                        creator.clone(),
                        schemas.clone(),
                    );
                    let (answer, answered) = oneshot::channel();
                    let (taken, took) = oneshot::channel::<()>();
                    let owner = Arc::clone(&self.db);
                    let owner_context = context.clone();
                    let owner_creator = creator.clone();
                    spawn_task(self.db.pool(), "db::view_registration", async move {
                        let outcome = registration.run_keeping_prefix().await;
                        let confirmed = match &outcome {
                            Ok(objects) => objects.clone(),
                            Err(partial) => partial.registered.clone(),
                        };
                        if answer.send(outcome).is_err() || took.await.is_err() {
                            owner
                                .abandon_view_acp_registrations(
                                    &owner_context,
                                    &owner_creator,
                                    confirmed,
                                )
                                .await;
                        }
                    });
                    let outcome = match answered.await {
                        Ok(outcome) => outcome,
                        Err(_) => {
                            break Err(Error::Other("the view registration did not answer".into()))
                        }
                    };
                    let (objects, failure) = match outcome {
                        Ok(objects) => (objects, None),
                        Err(partial) => (partial.registered, Some(partial.error)),
                    };
                    registered_objects.extend(objects);
                    cleanup.update(registered_objects.clone());
                    // The guard owns them now, so the owner lets them go. A
                    // failed send means the owner is gone, and the guard
                    // still owns them.
                    let _ = taken.send(());
                    if let Some(error) = failure {
                        break Err(error);
                    }
                    registered.push(schemas);
                }
                Err(Error::ViewBootstrap(error))
                    if matches!(error.as_ref(), Error::Query(QueryError::NeedsInput(_))) =>
                {
                    let Error::Query(QueryError::NeedsInput(request)) = error.as_ref() else {
                        unreachable!("matched a bootstrap input request above")
                    };
                    let inputs = bootstrap.as_ref().expect("bootstrap error has inputs");
                    let mutator = crate::AutoCommitMutator::new(self.db.clone())
                        .with_prepared_inputs_value(inputs.memo.clone());
                    if let Err(error) = inputs
                        .memo
                        .answer_wave(request, |wave| {
                            mutator.resolve_prepared_inputs_as(context, wave)
                        })
                        .await
                        .map_err(|error| Error::ViewBootstrap(Box::new(Error::Query(error))))
                    {
                        break Err(error);
                    }
                }
                result => break result,
            }
        };
        if let Err(error) = &result {
            if crate::view::ops::commit_may_have_landed(error) {
                // The view may be defined: its ACP objects and refresh
                // actions are kept, as undoing them could strip a committed
                // view of the registrations it depends on.
                tracing::warn!(%error, "AddView commit outcome unknown; keeping its registrations and actions");
                return result;
            }
            // Ownership leaves the guard before the first await below: a
            // dropped request must not lose the failure it already knows.
            let reason = match error {
                Error::ViewBuild(source) => source.to_string(),
                error => error.to_string(),
            };
            // The guard holds the leases; this local clone must not outlive
            // it, or the settlement cannot take them by value.
            drop(actions);
            if let Some(done) = cleanup.settle_detached(AbandonedActions::Failed(reason)) {
                let _ = done.await;
            }
        } else {
            cleanup.disarm();
        }
        result
    }

    async fn add_view_attempt(
        &self,
        attempt: AddViewAttempt<'_>,
    ) -> Result<Vec<CollectionVersion>> {
        let AddViewAttempt {
            context,
            collections,
            creator,
            bootstrap,
            registered,
            actions,
            commit_started,
        } = attempt;
        let db = self.db.clone();
        let request = context.clone();
        if let Some(id) = context.txn() {
            return self
                .in_txn(context, &id.to_string(), move |owned| {
                    Box::pin(async move {
                        owned.begin_operation_statement()?;
                        let result = async {
                            let created = db
                                .stage_view(owned.alone()?, &request, collections, creator)
                                .await?;
                            let txn = owned.lend()?;
                            db.materialize_view(
                                &txn,
                                &request,
                                &created,
                                owned.lens_store(),
                                bootstrap.as_ref(),
                                None,
                            )
                            .await?;
                            Ok(created)
                        }
                        .await;
                        finish_statement(owned, result)
                    })
                })
                .await;
        }

        let registered = Arc::new(registered);
        self.db
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let request = request.clone();
                let collections = collections.clone();
                let creator = creator.clone();
                let bootstrap = bootstrap.clone();
                let registered = registered.clone();
                let actions = actions.clone();
                let commit_started = Arc::clone(&commit_started);
                Box::pin(async move {
                    commit_started.store(false, Ordering::Release);
                    let created = db.stage_view(txn, &request, collections, creator).await?;
                    db.materialize_view(
                        txn,
                        &request,
                        &created,
                        db.lens_store().clone(),
                        bootstrap.as_ref(),
                        actions.as_deref().map(Vec::as_slice),
                    )
                    .await?;
                    txn.prepare_view_collection_registrations(&registered)
                        .await?;
                    if let Some(actions) = actions {
                        {
                            let systemstore = txn.systemstore()?;
                            for action in actions.iter() {
                                db.stage_action_completion(&systemstore, action).await?;
                            }
                        }
                        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                            for action in actions.iter() {
                                db.publish_completed_action(action);
                            }
                        })))?;
                    }
                    commit_started.store(true, Ordering::Release);
                    Ok(created)
                })
            })
            .await
    }

    /// Replace caches in the caller's transaction, restoring the statement on error.
    pub async fn refresh_views_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        selector: schema::CollectionSelector,
    ) -> Result<()> {
        let db = self.db.clone();
        let request = context.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                db.check_node_access_in_txn(&request, txn.acpstore()?, NodePermission::ViewRefresh)
                    .await?;
                if txn.is_readonly()? {
                    return Err(Error::Storage(storage::Error::ReadOnlyTxn));
                }
                owned.begin_operation_statement()?;
                let result = async {
                    let txn = owned.lend()?;
                    db.refresh_views_with_actions(&txn, &selector, owned.lens_store())
                        .await
                }
                .await;
                finish_statement(owned, result)
            })
        })
        .await
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    async fn abandon_view_acp_registrations(
        self: &Arc<Self>,
        context: &RequestContext,
        creator: &identity::Did,
        objects: Vec<RegisteredAcpObject>,
    ) {
        // Another request may have committed the same view meanwhile, taking
        // the object this one registered as already settled: it is that
        // view's now and stays.
        let defined = match self.get_all_active_collections_internal() {
            Ok(collections) => collections
                .into_iter()
                .map(|collection| collection.collection_id)
                .collect::<Vec<_>>(),
            Err(error) => {
                tracing::warn!(%error, "kept an incomplete AddView's ACP registration: the catalog could not be read");
                return;
            }
        };
        let objects: Vec<_> = objects
            .into_iter()
            .filter(|object| !defined.iter().any(|id| id == object.object_id()))
            .collect();
        if objects.is_empty() {
            return;
        }
        if self.document_acp().is_none() {
            return;
        }
        if let Err(error) = self
            .stage_view_acp_cleanup(context, creator, &objects)
            .await
        {
            tracing::warn!(%error, "could not retain an incomplete AddView's ACP cleanup");
        }
        self.settle_view_acp_cleanup().await;
    }

    async fn stage_view(
        self: &Arc<Self>,
        txn: &DbTxn<S>,
        request: &RequestContext,
        collections: Vec<CollectionVersion>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        self.check_node_access_in_txn(request, txn.acpstore()?, NodePermission::ViewAdd)
            .await?;
        self.validate_downsamples_with_txn(txn, &collections)
            .await?;
        let created = self
            .stage_new_collections(
                txn,
                request,
                collections,
                self.document_acp().cloned(),
                creator,
            )
            .await?;
        let ids: Vec<_> = created
            .iter()
            .map(|col| col.collection_id.clone())
            .collect();
        let db = self.clone();
        txn.on_commit(OnCommit::Ordered(Box::new(move || {
            for id in &ids {
                let _ = db.unforbid_collection_id(id);
            }
        })))?;
        Ok(created)
    }

    fn materialize_view<'attempt>(
        self: &'attempt Arc<Self>,
        txn: &'attempt LentTxn<S>,
        request: &'attempt RequestContext,
        created: &'attempt [CollectionVersion],
        lenses: Arc<dyn lens::TransformStore>,
        bootstrap: Option<&'attempt BootstrapInputs>,
        actions: Option<&'attempt [ActionExecutionLease]>,
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'attempt, Result<()>> {
        Box::pin(async move {
            let materialized: Vec<_> = created
                .iter()
                .filter(|col| crate::is_refreshable_view(col))
                .collect();
            if !materialized.is_empty() {
                let selector = schema::CollectionSelector::with_names(
                    materialized.iter().map(|col| col.name.clone()).collect(),
                );
                let result = match actions {
                    Some(actions) => {
                        let claimed = actions
                            .iter()
                            .map(|action| action.collection_id().to_owned())
                            .collect::<Vec<_>>();
                        self.refresh_views_with_txn(txn, &selector, &claimed, lenses)
                            .await
                    }
                    None if request.txn().is_some() => {
                        self.refresh_views_with_actions(txn, &selector, lenses)
                            .await
                    }
                    // The finalized IDs are available only after staging. Register
                    // after this attempt releases its transaction.
                    None => {
                        return Err(Error::ViewRefreshActionInput(
                            materialized
                                .iter()
                                .map(|col| col.collection_id.clone())
                                .collect(),
                        ))
                    }
                };
                result.map_err(|error| Error::ViewBuild(Box::new(error)))?;
            }
            if let Some(inputs) = bootstrap {
                self.bootstrap_downsamples_with_txn(txn, request, created, inputs)
                    .await
                    .map_err(|error| Error::ViewBootstrap(Box::new(error)))?;
            }
            Ok(())
        })
    }
}
