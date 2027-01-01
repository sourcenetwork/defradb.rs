//! View statements on an explicit transaction or a retried autocommit attempt.

use super::*;
use acp::nac::NodePermission;
use query::error::QueryError;
use query::mutator::DocMutator;
use rapidhash::{RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Iterator as KvIterator, OnAbort, OnCommit, Store};
use storage::keys::systemstore::ViewAcpRegistrationKey;
use storage::keys::view_acp_cleanup::ViewAcpCleanupSequenceKey;

use crate::database::action::{ActionExecutionLease, ViewCleanupCheckpoint};
use crate::downsample::BootstrapInputs;
use crate::txn::{
    may_have_committed, view_acp_cleaned_value, view_acp_cleanup_token, view_acp_cleanup_value,
    view_acp_durable_token, DbTxn, LentTxn, OwedAcpRegistration, RegisteredAcpObject,
    ViewAcpCleanupClaim, ViewAcpCleanupToken, ViewAcpRegistrationInput, ViewRegistrationEvidence,
    ViewRegistrationIntent, ViewRegistrationPhase,
};

#[derive(Clone, Default)]
struct PreparedViewRegistrations {
    inputs: Vec<ViewAcpRegistrationInput>,
    owned: RapidHashSet<RegisteredAcpObject>,
    unattributed: RapidHashSet<RegisteredAcpObject>,
    receipts: RapidHashMap<RegisteredAcpObject, acp::VeraRegistrationReceipt>,
    standalone_cleanup: Option<u64>,
    attempts: Vec<ViewRegistrationIntent>,
}

impl PreparedViewRegistrations {
    fn record(&mut self, evidence: ViewRegistrationEvidence) {
        for handoff in evidence.handoffs {
            if let Some(intent) = self
                .attempts
                .iter_mut()
                .find(|intent| intent.id == handoff.id)
            {
                intent.handoff = Some(handoff);
            }
        }
        for object in evidence.created {
            self.unattributed.remove(&object);
            self.owned.insert(object);
        }
        for object in evidence.unattributed {
            self.owned.remove(&object);
            self.receipts.remove(&object);
            self.unattributed.insert(object);
        }
        self.receipts.extend(
            evidence
                .receipts
                .into_iter()
                .filter(|(object, _)| self.owned.contains(object)),
        );
    }

    fn receipts(&self) -> Vec<(RegisteredAcpObject, acp::VeraRegistrationReceipt)> {
        self.receipts
            .iter()
            .map(|(object, receipt)| (object.clone(), *receipt))
            .collect()
    }

    fn cleanup_checkpoint(&self, creator: &identity::Did) -> ViewCleanupCheckpoint {
        if !self.unattributed.is_empty() || !self.attempts.is_empty() {
            ViewCleanupCheckpoint::AwaitingEvidence {
                creator: creator.to_string(),
                candidates: self.unattributed.iter().cloned().collect(),
                owned: self.owned.iter().cloned().collect(),
                receipts: self.receipts(),
                attempts: self.attempts.clone(),
            }
        } else if !self.owned.is_empty() {
            ViewCleanupCheckpoint::AwaitingAuthority {
                creator: creator.to_string(),
                objects: self.owned.iter().cloned().collect(),
                receipts: self.receipts(),
            }
        } else {
            ViewCleanupCheckpoint::None
        }
    }
}

struct ViewAcpCleanupClaimGuard {
    db: Arc<crate::database::DB>,
    token: ViewAcpCleanupToken,
    ids: Vec<String>,
}

impl Drop for ViewAcpCleanupClaimGuard {
    fn drop(&mut self) {
        for id in &self.ids {
            self.db.release_view_acp_cleanup_claim(id, self.token);
        }
    }
}

impl ViewAcpCleanupClaimGuard {
    fn release(&mut self, id: &str) {
        self.db.release_view_acp_cleanup_claim(id, self.token);
        self.ids.retain(|candidate| candidate != id);
    }
}

struct ClaimedViewAcpCleanup {
    claimed: Vec<RegisteredAcpObject>,
    active: Vec<String>,
    waiting: Vec<String>,
    token: ViewAcpCleanupToken,
    guard: Option<ViewAcpCleanupClaimGuard>,
}

impl DbTransactionRegistry {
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
        let mut registered = PreparedViewRegistrations::default();
        let mut _standalone_registration_lease = None;
        let result = loop {
            let result = self
                .add_view_attempt(
                    context,
                    collections.clone(),
                    creator.clone(),
                    bootstrap.clone(),
                    registered.clone(),
                )
                .await;
            match result {
                Err(Error::ViewCollectionAcpInput(input)) => {
                    let (Some(provider), Some(creator)) = (self.db.document_acp(), creator.clone())
                    else {
                        break Err(Error::Other(
                            "view registration requires a document ACP provider and a creator"
                                .into(),
                        ));
                    };
                    let registration = OwedAcpRegistration::new(
                        context,
                        provider.clone(),
                        creator.clone(),
                        input.schemas.clone(),
                    );
                    if registered.standalone_cleanup.is_none() {
                        match self.db.allocate_view_action_batch().await {
                            Ok(id) => match self.db.claim_view_registration_cleanup(id) {
                                Ok(lease) => {
                                    _standalone_registration_lease = Some(lease);
                                    registered.standalone_cleanup = Some(id);
                                }
                                Err(error) => break Err(Error::ViewBuild(Box::new(error))),
                            },
                            Err(error) => break Err(Error::ViewBuild(Box::new(error))),
                        }
                    }
                    let leases: Option<&[ActionExecutionLease]> = None;
                    let standalone = registered.standalone_cleanup;
                    let dispatch = match self.db.view_registration_dispatch(leases, standalone) {
                        Ok(dispatch) => dispatch,
                        Err(error) => break Err(Error::ViewBuild(Box::new(error))),
                    };
                    let provider_result = registration
                        .run_keeping_prefix(
                            &dispatch,
                            |objects: Vec<RegisteredAcpObject>,
                             attempts: Vec<acp::ViewRegistrationAttempt>,
                             journal: Option<acp::ViewJournalId>| {
                                registered
                                    .attempts
                                    .extend(attempts.into_iter().map(|attempt| {
                                        ViewRegistrationIntent {
                                            id: attempt.id,
                                            objects: objects
                                                [attempt.start..attempt.start + attempt.len]
                                                .to_vec(),
                                            handoff: None,
                                            dispatch: journal.map(ViewRegistrationPhase::Planned),
                                        }
                                    }));
                                let cleanup = ViewCleanupCheckpoint::AwaitingEvidence {
                                    creator: creator.to_string(),
                                    candidates: registered
                                        .unattributed
                                        .iter()
                                        .cloned()
                                        .chain(objects.into_iter().filter(|_| journal.is_none()))
                                        .collect(),
                                    owned: registered.owned.iter().cloned().collect(),
                                    receipts: registered.receipts(),
                                    attempts: registered.attempts.clone(),
                                };
                                async move {
                                    self.db
                                        .checkpoint_view_registration(leases, standalone, cleanup)
                                        .await
                                        .map_err(|error| Error::ViewBuild(Box::new(error)))
                                }
                            },
                        )
                        .await;
                    if registered.attempts.iter().any(|attempt| {
                        matches!(attempt.dispatch, Some(ViewRegistrationPhase::Planned(_)))
                    }) {
                        // A release can commit even when its caller loses the answer.
                        // Do not replace the durable phases with the in-memory plan.
                        registered.attempts =
                            match self.db.cancel_view_registration_plan(dispatch.key).await {
                                Ok(attempts) => attempts,
                                Err(error) => return Err(Error::ViewBuild(Box::new(error))),
                            };
                    }
                    let provider_error = match provider_result {
                        Ok(evidence) => {
                            registered.record(evidence);
                            None
                        }
                        Err(partial) => {
                            registered.record(partial.evidence);
                            Some(partial.error)
                        }
                    };
                    if let Err(error) = self
                        .db
                        .checkpoint_view_registration(
                            leases,
                            registered.standalone_cleanup,
                            registered.cleanup_checkpoint(&creator),
                        )
                        .await
                    {
                        tracing::warn!(%error, "view registration evidence could not be checkpointed");
                        break Err(
                            provider_error.unwrap_or_else(|| Error::ViewBuild(Box::new(error)))
                        );
                    }
                    let mut ack_error = None;
                    for intent in &mut registered.attempts {
                        if let Some(handoff) = intent.handoff {
                            match provider.acknowledge_view_registration(handoff).await {
                                Ok(()) => intent.objects.clear(),
                                Err(error) => ack_error = Some(error),
                            }
                        }
                    }
                    registered
                        .attempts
                        .retain(|intent| !intent.objects.is_empty());
                    if let Some(error) = provider_error {
                        break Err(error);
                    }
                    if let Some(error) = ack_error {
                        break Err(Error::from(error));
                    }
                    input.replace_in(&mut registered.inputs);
                }
                Err(error @ Error::ViewCollectionAcpCleanup(_)) if context.txn().is_some() => {
                    break Err(error);
                }
                Err(Error::ViewCollectionAcpCleanup(ids)) => {
                    if let Err(error) = self.db.wait_for_view_acp_cleanup(&ids).await {
                        break Err(error);
                    }
                    registered.inputs.clear();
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
        let created = match result {
            Ok(created) => created,
            Err(error) => {
                return self
                    .settle_failed_add_view(context, creator, registered, &collections, error)
                    .await
            }
        };
        // The views are committed: their builds start now, and one that fails
        // leaves its view in place with an errored action
        // (`defra.view.atomic_materialization.failure`).
        if context.txn().is_none() {
            self.db
                .build_views(None, stored_views(&created))
                .await
                .map_err(|error| Error::ViewBuild(Box::new(error)))?;
        }
        Ok(created)
    }

    /// Settles an `AddView` that failed or whose commit answered
    /// indeterminate. Its standalone cleanup obligation, retired by the
    /// commit, says whether it landed: a landed one keeps its views and
    /// registrations and builds its stored views; one that did not land undoes
    /// its registrations (`defra.view.atomic_materialization.actions.indeterminate`).
    async fn settle_failed_add_view(
        &self,
        context: &RequestContext,
        creator: Option<identity::Did>,
        mut registered: PreparedViewRegistrations,
        requested: &[CollectionVersion],
        error: Error,
    ) -> Result<Vec<CollectionVersion>> {
        if may_have_committed(&error) {
            let evidence = match registered.standalone_cleanup {
                Some(id) => Some(self.db.standalone_view_cleanup_is_owed(id).await),
                None => None,
            };
            if let Some(Err(outcome_error)) = &evidence {
                tracing::warn!(%outcome_error, "could not resolve standalone view outcome; keeping its cleanup obligation");
            }
            // Only an owed cleanup says the commit did not land. Without that
            // proof the views may exist with their build records written, so
            // the catalog is restored and whatever landed is built; when
            // nothing landed there is nothing to build.
            if !matches!(evidence, Some(Ok(true))) {
                self.db.restore_landed_views(requested).await;
            }
            match evidence {
                Some(Ok(true)) | None => {}
                Some(Ok(false)) | Some(Err(_)) => return Err(error),
            }
        }
        let cleaned = if let Some(creator) = &creator {
            self.db
                .abandon_view_acp_registrations(
                    context,
                    creator,
                    registered.owned.iter().cloned().collect(),
                )
                .await
        } else {
            registered.owned.is_empty()
        };
        if cleaned {
            registered.owned.clear();
            registered.receipts.clear();
        }
        if let (Some(id), Some(creator)) = (registered.standalone_cleanup, &creator) {
            if let Err(error) = self
                .db
                .checkpoint_standalone_view_cleanup(id, registered.cleanup_checkpoint(creator))
                .await
            {
                tracing::warn!(%error, "standalone view cleanup outcome is still owed");
            }
        }
        Err(error)
    }
}

impl DB {
    /// Reloads the catalog and builds the stored views among `requested`
    /// that an indeterminate `AddView` commit landed.
    async fn restore_landed_views(self: &Arc<Self>, requested: &[CollectionVersion]) {
        if let Err(reload_error) = self.load_collections().await {
            tracing::warn!(%reload_error, "landed view catalog could not be restored");
            return;
        }
        let landed = self.landed_views(requested);
        if let Err(build_error) = self.build_views(None, landed).await {
            tracing::warn!(%build_error, "a landed view's build failed");
        }
    }
}

/// Writes the build record of each stored view among `created`, in the
/// transaction that adds them (`defra.view.atomic_materialization.actions`).
async fn stage_build_records(
    systemstore: &datastore::NamespaceView,
    created: &[CollectionVersion],
) -> Result<()> {
    // A view this transaction creates has no earlier record to replace.
    for view in created
        .iter()
        .filter(|view| crate::is_refreshable_view(view))
    {
        crate::database::action::stage_action_start(
            systemstore,
            &view.collection_id,
            defra_core::Action::REFRESH_DATASTORE,
            &view.version_id,
        )
        .await?;
    }
    Ok(())
}

/// The stored views among `created`, each owed a build once they commit.
fn stored_views(created: &[CollectionVersion]) -> Vec<crate::view::builds::BuildAsk> {
    created
        .iter()
        .filter(|view| crate::is_refreshable_view(view))
        .map(crate::view::builds::BuildAsk::of)
        .collect()
}

impl DB {
    async fn abandon_view_acp_registrations(
        self: &Arc<Self>,
        context: &RequestContext,
        creator: &identity::Did,
        objects: Vec<RegisteredAcpObject>,
    ) -> bool {
        if objects.is_empty() {
            return true;
        }
        let Some(provider) = self.document_acp() else {
            return false;
        };
        let mut remaining = objects;
        let mut complete = true;
        loop {
            if remaining.is_empty() {
                return complete;
            }
            match self.claim_view_acp_cleanup(remaining.clone()).await {
                Ok(claimed) => {
                    let ClaimedViewAcpCleanup {
                        claimed: claimed_objects,
                        active,
                        waiting,
                        token,
                        guard,
                    } = claimed;
                    if let Err(error) = OwedAcpRegistration::unregister(
                        context,
                        provider.clone(),
                        creator.clone(),
                        claimed_objects.clone(),
                    )
                    .await
                    {
                        complete = false;
                        tracing::warn!(%error, "failed to undo an incomplete AddView's ACP registration");
                    }
                    if let Err(error) = self.finish_view_acp_cleanup(&claimed_objects, token).await
                    {
                        complete = false;
                        tracing::warn!(%error, "failed to clear an incomplete AddView's ACP cleanup claim");
                    }
                    drop(guard);
                    let mut done = claimed_objects;
                    done.extend(
                        active
                            .iter()
                            .filter_map(|id| {
                                remaining.iter().find(|object| object.object_id() == id)
                            })
                            .cloned(),
                    );
                    remaining.retain(|object| !done.contains(object));
                    if waiting.is_empty() {
                        return complete;
                    }
                    if let Err(error) = self.wait_for_view_acp_cleanup(&waiting).await {
                        tracing::warn!(%error, "kept an incomplete AddView's ACP registration: cleanup wait failed");
                        return false;
                    }
                }
                Err(Error::ViewCollectionAcpCleanup(ids)) => {
                    if let Err(error) = self.wait_for_view_acp_cleanup(&ids).await {
                        tracing::warn!(%error, "kept an incomplete AddView's ACP registration: cleanup wait failed");
                        return false;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "kept an incomplete AddView's ACP registration: cleanup could not claim it");
                    return false;
                }
            }
        }
    }
}

impl DbTransactionRegistry {
    async fn add_view_attempt(
        &self,
        context: &RequestContext,
        collections: Vec<CollectionVersion>,
        creator: Option<identity::Did>,
        bootstrap: Option<BootstrapInputs>,
        registered: PreparedViewRegistrations,
    ) -> Result<Vec<CollectionVersion>> {
        let db = self.db.clone();
        let request = context.clone();
        if let Some(id) = context.txn() {
            return self
                .in_txn(context, &id.to_string(), move |owned| {
                    Box::pin(async move {
                        owned.begin_operation_statement()?;
                        let result = async {
                            let created = db
                                .stage_view(owned.alone()?, &request, collections, creator.clone())
                                .await?;
                            let txn = owned.lend()?;
                            db.check_view_lens_scopes(&txn, &created, owned.lens_store().as_ref())
                                .await?;
                            txn.prepare_view_collection_registrations(&registered.inputs)
                                .await?;
                            db.bootstrap_views(&txn, &request, &created, bootstrap.as_ref())
                                .await?;
                            stage_build_records(&txn.systemstore()?, &created).await?;
                            db.build_views_on_commit(&txn, stored_views(&created))?;
                            if let Some(id) = registered.standalone_cleanup {
                                let db = db.clone();
                                let commit = txn.commit_token();
                                txn.on_commit(OnCommit::Async(Box::new(move || {
                                    Box::pin(async move {
                                        let cleanup = db.clone();
                                        db.beside_commit(
                                            commit.load_clone(),
                                            "db::view_cleanup_retire",
                                            async move {
                                                if let Err(error) = cleanup
                                                    .checkpoint_standalone_view_cleanup(
                                                        id,
                                                        ViewCleanupCheckpoint::None,
                                                    )
                                                    .await
                                                {
                                                    tracing::warn!(%error, "committed view cleanup retirement is still owed");
                                                }
                                            },
                                        )
                                        .await;
                                    })
                                })))?;
                            }
                            if let Some(creator) = creator.filter(|_| !registered.owned.is_empty())
                            {
                                let db = db.clone();
                                let request = request.clone();
                                txn.on_abort(OnAbort::Async(Box::new(move || {
                                    Box::pin(async move {
                                        let mut registered = registered;
                                        let cleaned = db.abandon_view_acp_registrations(
                                            &request,
                                            &creator,
                                            registered.owned.iter().cloned().collect(),
                                        )
                                        .await;
                                        if cleaned {
                                            registered.owned.clear();
                                            registered.receipts.clear();
                                        }
                                        if let Some(id) = registered.standalone_cleanup {
                                            if let Err(error) = db.checkpoint_standalone_view_cleanup(
                                                id, registered.cleanup_checkpoint(&creator),
                                            ).await {
                                                tracing::warn!(%error, "aborted view cleanup outcome is still owed");
                                            }
                                        }
                                    })
                                })))?;
                            }
                            Ok(created)
                        }
                        .await;
                        super::finish_statement(owned, result)
                    })
                })
                .await;
        }

        let standalone_cleanup = registered.standalone_cleanup;
        let registered = Arc::new(registered.inputs);
        self.db
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let request = request.clone();
                let collections = collections.clone();
                let creator = creator.clone();
                let bootstrap = bootstrap.clone();
                let registered = registered.clone();
                Box::pin(async move {
                    let created = db.stage_view(txn, &request, collections, creator).await?;
                    db.check_view_lens_scopes(txn, &created, db.lens_store().as_ref())
                        .await?;
                    db.bootstrap_views(txn, &request, &created, bootstrap.as_ref())
                        .await?;
                    stage_build_records(&txn.systemstore()?, &created).await?;
                    txn.prepare_view_collection_registrations(&registered)
                        .await?;
                    if let Some(id) = standalone_cleanup {
                        db.retire_standalone_view_cleanup(&txn.systemstore()?, id)
                            .await?;
                    }
                    Ok(created)
                })
            })
            .await
    }

    /// `RefreshViews` in the caller's transaction: checks the caller's
    /// permission and the selection there, and returns at once; the builds
    /// start once the transaction commits, and none if it is discarded
    /// (`defra.view.atomic_materialization`).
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
                    let collections = db.refresh_collections(&txn, &selector).await?;
                    let targets = crate::view::ops::refresh_targets(&collections, &selector)?;
                    let systemstore = txn.systemstore()?;
                    let mut asks = Vec::with_capacity(targets.len());
                    for view in targets {
                        crate::database::action::stage_view_build_record(&systemstore, view)
                            .await?;
                        asks.push(crate::view::builds::BuildAsk::of(view));
                    }
                    drop(systemstore);
                    db.build_views_on_commit(&txn, asks)
                }
                .await;
                super::finish_statement(owned, result)
            })
        })
        .await
    }
}

impl DB {
    async fn claim_view_acp_cleanup(
        self: &Arc<Self>,
        objects: Vec<RegisteredAcpObject>,
    ) -> Result<ClaimedViewAcpCleanup> {
        let mut unique = Vec::new();
        for object in objects {
            if !unique.contains(&object) {
                unique.push(object);
            }
        }
        if unique.is_empty() {
            return Ok(ClaimedViewAcpCleanup {
                claimed: Vec::new(),
                active: Vec::new(),
                waiting: Vec::new(),
                token: 0,
                guard: None,
            });
        }

        let reservation = storage::stores::Systemstore::new(self.store().clone())
            .allocate(&ViewAcpCleanupSequenceKey.bytes(), 1)
            .await?;
        let token = view_acp_durable_token(reservation.start);
        let mut candidates = Vec::new();
        let mut waiting = Vec::new();
        for object in unique {
            let id = object.object_id().to_string();
            let claim = self.view_acp_cleanup_events.get_or_insert(
                id.clone(),
                Arc::new(ViewAcpCleanupClaim {
                    token,
                    event: Arc::new(regolith::sync::Event::new()),
                }),
            );
            if claim.token == token {
                candidates.push(object);
            } else {
                waiting.push(id);
            }
        }
        if candidates.is_empty() {
            return Ok(ClaimedViewAcpCleanup {
                claimed: Vec::new(),
                active: Vec::new(),
                waiting,
                token,
                guard: None,
            });
        }

        let mut guard = ViewAcpCleanupClaimGuard {
            db: self.clone(),
            token,
            ids: candidates
                .iter()
                .map(|object| object.object_id().to_string())
                .collect(),
        };
        let db = self.clone();
        let claimed = candidates.clone();
        let result = self
            .transact_db_with_txn(move |txn| {
                let db = db.clone();
                let objects = claimed.clone();
                Box::pin(async move {
                    let versions = db.get_all_collection_versions_with_txn(txn).await?;
                    let systemstore = txn.systemstore()?;
                    let mut claimed = Vec::new();
                    let mut active = Vec::new();
                    for object in &objects {
                        if versions.iter().any(|version| {
                            version.is_active && version.collection_id == object.object_id()
                        }) {
                            active.push(object.object_id().to_string());
                            continue;
                        }
                        let key = ViewAcpRegistrationKey::new(object.object_id());
                        systemstore
                            .set(&key.bytes(), &view_acp_cleanup_value(token))
                            .await?;
                        claimed.push(object.clone());
                    }
                    Ok((claimed, active))
                })
            })
            .await;

        match result {
            Ok((claimed, active)) => {
                for id in &active {
                    guard.release(id);
                }
                Ok(ClaimedViewAcpCleanup {
                    claimed,
                    active,
                    waiting,
                    token,
                    guard: Some(guard),
                })
            }
            Err(error) => Err(error),
        }
    }

    async fn finish_view_acp_cleanup(
        self: &Arc<Self>,
        objects: &[RegisteredAcpObject],
        token: ViewAcpCleanupToken,
    ) -> Result<()> {
        let objects = objects.to_vec();
        let finishing = objects.clone();
        let result = self
            .transact_db_with_txn(move |txn| {
                let objects = objects.clone();
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    for object in &objects {
                        let key = ViewAcpRegistrationKey::new(object.object_id());
                        let current = systemstore.get(&key.bytes()).await.map_err(Error::from)?;
                        if current.as_deref().and_then(view_acp_cleanup_token) == Some(token) {
                            systemstore
                                .set(&key.bytes(), &view_acp_cleaned_value(token))
                                .await?;
                        }
                    }
                    Ok(())
                })
            })
            .await;
        for object in &finishing {
            self.release_view_acp_cleanup_claim(object.object_id(), token);
        }
        result
    }

    async fn wait_for_view_acp_cleanup(self: &Arc<Self>, ids: &[String]) -> Result<()> {
        loop {
            let mut stale = Vec::new();
            let mut waited = false;
            for id in ids {
                match self.view_acp_cleanup_events.get(id) {
                    Some(claim) => {
                        claim.event.wait().await;
                        waited = true;
                    }
                    None => stale.push(id.clone()),
                }
            }
            // A released claim whose tombstone commit failed leaves its durable
            // marker live, so look again and settle it before waking the caller.
            if waited {
                continue;
            }
            if stale.is_empty() || !self.mark_stale_view_acp_cleanup_claims(&stale).await? {
                return Ok(());
            }
        }
    }

    fn release_view_acp_cleanup_claim(&self, id: &str, token: ViewAcpCleanupToken) {
        if let Some(claim) = self
            .view_acp_cleanup_events
            .remove_if(id, |claim| claim.token == token)
        {
            claim.event.set();
        }
    }

    async fn mark_stale_view_acp_cleanup_claims(self: &Arc<Self>, ids: &[String]) -> Result<bool> {
        let db = self.clone();
        let ids = ids.to_vec();
        self.transact_db_with_txn(move |txn| {
            let db = db.clone();
            let ids = ids.clone();
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let mut cleared = false;
                for id in ids {
                    let key = ViewAcpRegistrationKey::new(&id);
                    let current = systemstore.get(&key.bytes()).await.map_err(Error::from)?;
                    let Some(current_token) = current.as_deref().and_then(view_acp_cleanup_token)
                    else {
                        continue;
                    };
                    if db
                        .view_acp_cleanup_events
                        .get(&id)
                        .is_some_and(|claim| claim.token == current_token)
                    {
                        continue;
                    }
                    systemstore
                        .set(&key.bytes(), &view_acp_cleaned_value(current_token))
                        .await?;
                    cleared = true;
                }
                Ok(cleared)
            })
        })
        .await
    }

    pub(crate) async fn recover_view_acp_cleanup_claims(&self) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        let mut iter = systemstore
            .iterator(IterOptions::new().with_prefix(ViewAcpRegistrationKey::prefix()))
            .await?;
        let mut cleaning_keys = Vec::new();
        while let Some(pair) = iter.next().await? {
            if let Some(token) = view_acp_cleanup_token(&pair.value) {
                cleaning_keys.push((pair.key, token));
            }
        }
        iter.close().await?;
        if cleaning_keys.is_empty() {
            drop(systemstore);
            txn.discard()?;
            return Ok(());
        }
        for (key, token) in cleaning_keys {
            systemstore
                .set(&key, &view_acp_cleaned_value(token))
                .await?;
        }
        drop(systemstore);
        txn.commit().await
    }

    async fn stage_view(
        self: &Arc<Self>,
        txn: &DbTxn,
        request: &RequestContext,
        collections: Vec<CollectionVersion>,
        creator: Option<identity::Did>,
    ) -> Result<Vec<CollectionVersion>> {
        self.check_node_access_in_txn(request, txn.acpstore()?, NodePermission::ViewAdd)
            .await?;
        self.validate_downsamples_with_txn(txn, &collections)
            .await?;
        let known = self.get_all_collection_versions_with_txn(txn).await?;
        let views: Vec<&CollectionVersion> = collections.iter().collect();
        ::views::check_blob_members_named(&views, &known)?;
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

    /// The statement's work on the views it creates that stays in its
    /// transaction: the downsample bootstrap (`defra.view.atomic_materialization.downsample_lifecycle`).
    /// No view is built here.
    fn bootstrap_views<'attempt>(
        self: &'attempt Arc<Self>,
        txn: &'attempt LentTxn,
        request: &'attempt RequestContext,
        created: &'attempt [CollectionVersion],
        bootstrap: Option<&'attempt BootstrapInputs>,
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'attempt, Result<()>> {
        Box::pin(async move {
            if let Some(inputs) = bootstrap {
                self.bootstrap_downsamples_with_txn(txn, request, created, inputs)
                    .await
                    .map_err(|error| Error::ViewBootstrap(Box::new(error)))?;
            }
            Ok(())
        })
    }
}
