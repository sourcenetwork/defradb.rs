//! View statements on an explicit transaction or a retried autocommit attempt.

use super::*;
use acp::nac::NodePermission;
use query::error::QueryError;
use query::mutator::DocMutator;
use query::txn::TxnTurn;
use schema::CollectionVersion;
use storage::corekv::OnCommit;

use crate::database::action::ActionExecutionLease;
use crate::downsample::BootstrapInputs;
use crate::txn::{DbTxn, LentTxn, OwedAcpRegistration, RegisteredAcpObject};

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
        let mut registered = Vec::new();
        let mut registered_objects = Vec::new();
        let mut actions = None;
        let result = loop {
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
                        Ok(leases) => actions = Some(Arc::new(leases)),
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
                    match OwedAcpRegistration::new(
                        context,
                        provider.clone(),
                        creator.clone(),
                        schemas.clone(),
                    )
                    .run_keeping_prefix()
                    .await
                    {
                        Ok(objects) => registered_objects.extend(objects),
                        Err(partial) => {
                            registered_objects.extend(partial.registered);
                            break Err(partial.error);
                        }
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
            if may_have_committed(error) {
                // The view may be defined: its ACP objects and refresh
                // actions are kept, as undoing them could strip a committed
                // view of the registrations it depends on.
                tracing::warn!(%error, "AddView commit outcome unknown; keeping its registrations and actions");
                return result;
            }
            if let Some(creator) = &creator {
                self.abandon_view_acp_registrations(context, creator, registered_objects)
                    .await;
            }
            if let Some(actions) = actions {
                let actions =
                    Arc::into_inner(actions).expect("AddView attempt released its actions");
                let reason = match error {
                    Error::ViewBuild(source) => source.to_string(),
                    error => error.to_string(),
                };
                for action in actions {
                    if let Err(action_error) = self.db.fail_action(action, &reason).await {
                        tracing::error!(error = %action_error, "Failed to record AddView refresh action error");
                    }
                }
            }
        }
        result
    }

    async fn abandon_view_acp_registrations(
        &self,
        context: &RequestContext,
        creator: &identity::Did,
        objects: Vec<RegisteredAcpObject>,
    ) {
        // Another request may have committed the same view meanwhile, taking
        // the object this one registered as already settled: it is that
        // view's now and stays.
        let defined = match self.db.get_all_active_collections_internal() {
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
        let Some(provider) = self.db.document_acp() else {
            return;
        };
        if let Err(error) =
            OwedAcpRegistration::unregister(context, provider.clone(), creator.clone(), objects)
                .await
        {
            tracing::warn!(%error, "failed to undo an incomplete AddView's ACP registration");
        }
    }

    async fn add_view_attempt(
        &self,
        context: &RequestContext,
        collections: Vec<CollectionVersion>,
        creator: Option<identity::Did>,
        bootstrap: Option<BootstrapInputs>,
        registered: Vec<Vec<CollectionVersion>>,
        actions: Option<Arc<Vec<ActionExecutionLease>>>,
    ) -> Result<Vec<CollectionVersion>> {
        let db = self.db.clone();
        let request = context.clone();
        if let Some(id) = context.txn() {
            return self
                .in_txn(context, &id.to_string(), move |owned| {
                    Box::pin(async move {
                        owned
                            .begin_statement()
                            .map_err(|error| Error::Other(error.to_string()))?;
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
                        owned
                            .end_statement(result.is_ok())
                            .map_err(|error| Error::Other(error.to_string()))?;
                        result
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
                Box::pin(async move {
                    let exclusive = Arc::get_mut(txn).ok_or(Error::TxnInUse)?;
                    let created = db
                        .stage_view(exclusive, &request, collections, creator)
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
                    let txn = Arc::get_mut(txn).ok_or(Error::TxnInUse)?;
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
                owned
                    .begin_statement()
                    .map_err(|error| Error::Other(error.to_string()))?;
                let result = async {
                    let txn = owned.lend()?;
                    db.refresh_views_with_actions(&txn, &selector, owned.lens_store())
                        .await
                }
                .await;
                owned
                    .end_statement(result.is_ok())
                    .map_err(|error| Error::Other(error.to_string()))?;
                result
            })
        })
        .await
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    async fn stage_view(
        self: &Arc<Self>,
        txn: &mut DbTxn<S>,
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

/// Whether `error` leaves the attempt's commit possibly landed.
fn may_have_committed(error: &Error) -> bool {
    let storage = match error {
        Error::Storage(error) | Error::Datastore(datastore::Error::Storage(error)) => error,
        _ => return false,
    };
    matches!(
        storage.commit_outcome(),
        Some(defra_core::CommitOutcome::Indeterminate)
    )
}
