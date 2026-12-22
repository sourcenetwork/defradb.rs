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

use crate::database::action::{ActionExecutionLease, ViewActionOutcome, ViewCleanupCheckpoint};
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
        let mut actions: Option<Arc<Vec<ActionExecutionLease>>> = None;
        let mut checkpoint_needed = false;
        let result = loop {
            if checkpoint_needed {
                if let Some(actions) = actions.as_deref() {
                    let cleanup = creator
                        .as_ref()
                        .map_or(ViewCleanupCheckpoint::None, |creator| {
                            registered.cleanup_checkpoint(creator)
                        });
                    if let Err(error) = self
                        .db
                        .checkpoint_view_action_attempt(actions, true, cleanup)
                        .await
                    {
                        break Err(Error::ViewBuild(Box::new(error)));
                    }
                }
                checkpoint_needed = false;
            }
            let result = self
                .add_view_attempt(
                    context,
                    collections.clone(),
                    creator.clone(),
                    bootstrap.clone(),
                    registered.clone(),
                    actions.clone(),
                )
                .await;
            match result {
                Err(Error::ViewRefreshActionInput(ids)) => {
                    match self.db.register_refresh_actions_for(&ids).await {
                        Ok(leases) => {
                            actions = Some(Arc::new(leases));
                            checkpoint_needed = true;
                        }
                        Err(error) => break Err(Error::ViewBuild(Box::new(error))),
                    }
                }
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
                    if actions.is_none() && registered.standalone_cleanup.is_none() {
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
                    let leases = actions.as_deref().map(Vec::as_slice);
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
                        registered.attempts = match self
                            .db
                            .cancel_view_registration_plan(dispatch.key)
                            .await
                        {
                            Ok(attempts) => attempts,
                            Err(error) => {
                                if let Some(actions) = leases {
                                    match self
                                        .db
                                        .reconcile_view_actions(actions, &error.to_string())
                                        .await
                                    {
                                        Ok(ViewActionOutcome::Busy) => {}
                                        Ok(outcome) => {
                                            self.db
                                                .finish_view_action_batch(
                                                    actions,
                                                    matches!(outcome, ViewActionOutcome::Failed),
                                                )
                                                .await
                                        }
                                        Err(action_error) => {
                                            tracing::warn!(%action_error, "view registration cancellation outcome is still owed")
                                        }
                                    }
                                }
                                return Err(Error::ViewBuild(Box::new(error)));
                            }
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
        if let Err(error) = &result {
            let unknown = may_have_committed(error);
            let reason = match error {
                Error::ViewBuild(source) => source.to_string(),
                error => error.to_string(),
            };
            let mut actions_settled = false;
            if unknown {
                if let Some(actions) = actions.as_ref() {
                    match self.db.reconcile_view_actions(actions, &reason).await {
                        Ok(ViewActionOutcome::Failed) => actions_settled = true,
                        Ok(ViewActionOutcome::Completed) => {
                            self.db.finish_view_action_batch(actions, false).await;
                            return result;
                        }
                        Ok(ViewActionOutcome::Busy) => {
                            tracing::warn!(%error, "AddView action outcome waits for a live owner; keeping its registrations");
                            return result;
                        }
                        Err(action_error) => {
                            tracing::warn!(%error, error = %action_error, "AddView action outcome could not be reconciled; keeping its registrations");
                            return result;
                        }
                    }
                } else if let Some(id) = registered.standalone_cleanup {
                    match self.db.standalone_view_cleanup_is_owed(id).await {
                        Ok(true) => {}
                        Ok(false) => {
                            if let Err(reload_error) = self.db.load_collections().await {
                                tracing::warn!(%reload_error, "landed live view catalog could not be restored");
                            }
                            return result;
                        }
                        Err(outcome_error) => {
                            tracing::warn!(%outcome_error, "could not resolve standalone view outcome; keeping its cleanup obligation");
                            return result;
                        }
                    }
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
            if let Some(actions) = actions.as_deref() {
                let mut waiting_on_owner = false;
                if !actions_settled {
                    match self.db.reconcile_view_actions(actions, &reason).await {
                        Ok(ViewActionOutcome::Busy) => waiting_on_owner = true,
                        Ok(_) => {}
                        Err(action_error) => {
                            tracing::error!(%error, error = %action_error, "failed to record AddView refresh action error");
                            return result;
                        }
                    }
                }
                let mut park_cleanup = !cleaned
                    || !registered.unattributed.is_empty()
                    || !registered.attempts.is_empty();
                if let Some(creator) = &creator {
                    if let Err(error) = self
                        .db
                        .checkpoint_view_action_attempt(
                            actions,
                            false,
                            registered.cleanup_checkpoint(creator),
                        )
                        .await
                    {
                        tracing::warn!(%error, "view cleanup outcome could not be checkpointed");
                        park_cleanup = true;
                    }
                }
                // A live owner keeps the batch and owner keys owed, but the
                // cleanup evidence this registration produced is still current.
                if waiting_on_owner {
                    return result;
                }
                self.db
                    .finish_view_action_batch(actions, park_cleanup)
                    .await;
            } else if let (Some(id), Some(creator)) = (registered.standalone_cleanup, &creator) {
                if let Err(error) = self
                    .db
                    .checkpoint_standalone_view_cleanup(id, registered.cleanup_checkpoint(creator))
                    .await
                {
                    tracing::warn!(%error, "standalone view cleanup outcome is still owed");
                }
            }
        } else if let Some(actions) = actions.as_deref() {
            self.db.finish_view_action_batch(actions, false).await;
        }
        result
    }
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
        actions: Option<Arc<Vec<ActionExecutionLease>>>,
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
                            db.materialize_view(
                                &txn,
                                &request,
                                &created,
                                owned.lens_store(),
                                bootstrap.as_ref(),
                                None,
                            )
                            .await?;
                            if let Some(id) = registered.standalone_cleanup {
                                let db = db.clone();
                                txn.on_commit(OnCommit::Async(Box::new(move || {
                                    Box::pin(async move {
                                        if let Err(error) = db.checkpoint_standalone_view_cleanup(
                                            id, ViewCleanupCheckpoint::None,
                                        ).await {
                                            tracing::warn!(%error, "committed view cleanup retirement is still owed");
                                        }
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
                let actions = actions.clone();
                Box::pin(async move {
                    let created = db.stage_view(txn, &request, collections, creator).await?;
                    db.check_view_lens_scopes(txn, &created, db.lens_store().as_ref())
                        .await?;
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
                    if let Some(id) = standalone_cleanup {
                        db.retire_standalone_view_cleanup(&txn.systemstore()?, id)
                            .await?;
                    }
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
        txn: &'attempt LentTxn,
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
                        let targets: Vec<CollectionVersion> =
                            materialized.iter().map(|view| (*view).clone()).collect();
                        self.refresh_views_with_txn(txn, &targets, actions, lenses)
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
                        ));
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
