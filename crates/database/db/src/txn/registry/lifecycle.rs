//! Transaction begin, requests, commit, discard and abandon, each a message
//! to the worker that owns the transaction.

use super::*;
use async_trait::async_trait;
use query::txn::{TransactionHandle, TransactionOutcome, TransactionRegistry, TxnJob, TxnOutput};
use storage::corekv::MaybeSend;
use web_time::Instant;

fn report_slow_phase(operation: &'static str, phase: &'static str, started: Instant) {
    let elapsed = started.elapsed();
    if elapsed >= Duration::from_secs(1) {
        tracing::warn!(
            target: "defradb.transaction_phase",
            operation,
            phase,
            elapsed_ms = elapsed.as_millis() as u64,
            "slow native transaction owner phase"
        );
    }
}

/// Runs `job` until it finishes or `timeout` passes, when the job is dropped
/// and the request fails.
async fn within<F>(timeout: Option<Duration>, job: F) -> query::Result<F::Output>
where
    F: std::future::Future,
{
    query::runner::within_deadline(timeout, job)
        .await
        .map_err(|error| match error {
            query::error::QueryError::Deadline(message) => {
                TransactionError::execution(message).into()
            }
            other => other,
        })
}

type OutcomeKept<T> = fn(&T) -> bool;

impl DbTransactionRegistry {
    /// Runs `commit` once the database's commit gate, if it has one, lets it
    /// through, and tells the gate when it has its outcome.
    async fn gated<F>(&self, commit: F) -> F::Output
    where
        F: std::future::Future,
    {
        self.gated_unless_kept(commit, |_| false).await
    }

    /// As [`Self::gated`], but an outcome `kept` names left the transaction
    /// open and uncommitted, so the gate is not told it ended.
    async fn gated_unless_kept<F>(&self, commit: F, kept: OutcomeKept<F::Output>) -> F::Output
    where
        F: std::future::Future,
    {
        let Some(gate) = self.db.options().commit_gate.clone() else {
            return commit.await;
        };
        gate.enter().await;
        let outcome = commit.await;
        if !kept(&outcome) {
            gate.ended();
        }
        outcome
    }

    /// Trusted embedded-host only: the owner admits the transaction turn and
    /// native NAC checks that owner on the same view. Never expose this
    /// capability as an HTTP or GraphQL request parameter.
    pub async fn change_host_nac_source_permission(
        &self,
        owner: &RequestContext,
        edge: query::txn::SourcePermission,
    ) -> crate::Result<bool> {
        let id = owner.txn().ok_or_else(|| {
            Error::Transaction(
                TransactionError::operation("an explicit transaction is required").into(),
            )
        })?;
        let handle = TransactionHandle::new(id.to_string());
        let inputs = query::prepared::PreparedInputMemo::default();
        loop {
            let job =
                query::txn::host_source_permission_job(owner.clone(), edge.clone(), inputs.clone())
                    .map_err(Error::Transaction)?;
            match self
                .run_as(owner, &handle, None, job)
                .await
                .map_err(Error::Transaction)?
            {
                Err(query::QueryError::Transaction(TransactionError::NeedsInput(request))) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs_with_projection(
                                &self.db, owner, &inputs, wave,
                            )
                        })
                        .await
                        .map_err(Error::Transaction)?
                }
                done => return done.map_err(Error::Transaction),
            }
        }
    }

    /// Refuses a request that requires node access control while it is off,
    /// before a call about a transaction that asks for no permission.
    async fn require_node_acp(&self, context: &RequestContext) -> query::Result<()> {
        self.db
            .require_node_acp(context)
            .await
            .map_err(operation_error)
    }

    /// A commit the owner could not take: `transaction not found`, with what
    /// the registry retains about the transaction. Only a retained abort says
    /// nothing committed; anything else (a commit retained, nothing retained,
    /// a reply lost) may have (`defra.txn.commit_outcome.no_open_txn`).
    fn commit_unavailable(
        &self,
        context: &RequestContext,
        id: TxnId,
        error: crate::txn::owner::Unavailable,
        handle: &TransactionHandle,
    ) -> query::QueryError {
        let error = unavailable(error, handle);
        let query::QueryError::Transaction(error @ TransactionError::NotFound(_)) = error else {
            return error;
        };
        let retained = self
            .owners()
            .ok()
            .and_then(|owners| owners.outcome(id, &self.caller(context)));
        error
            .with_commit_outcome(match retained {
                Some(crate::txn::owner::Outcome::Aborted) => {
                    defra_core::CommitOutcome::NotCommitted
                }
                _ => defra_core::CommitOutcome::Indeterminate,
            })
            .into()
    }
    async fn exec_in_txn<T>(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let scope = context.clone();
        let db = self.db.clone();
        let queued = Instant::now();
        self.owners()
            .map_err(|error| unavailable(error, handle))?
            .run(id, &self.caller(context), move |owned| {
                Box::pin(async move {
                    report_slow_phase("run", "queue", queued);
                    let started = Instant::now();
                    let ran = scope
                        .mirror(within(timeout, async {
                            serve(&db, &scope, owned).await?;
                            Ok(job(owned).await)
                        }))
                        .await
                        .and_then(|ran| ran);
                    report_slow_phase("run", "execute", started);
                    owned.after_request();
                    ran
                })
            })
            .await
            .map_err(|error| unavailable(error, handle))?
    }

    async fn exec_read<T>(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        let queued = Instant::now();
        let db = self.db.clone();
        let scope = context.clone();
        self.owners()
            .map_err(|error| TransactionError::execution(error.to_string()))?
            .run_anywhere("txn.read", move || async move {
                report_slow_phase("read", "queue", queued);
                let started = Instant::now();
                let request = scope.clone();
                let result = scope
                    .mirror(async move {
                        let txn = db
                            .new_txn(true)
                            .await
                            .map_err(crate::error::transaction_error)?;
                        // A snapshot of its own, never registered: no ID names it.
                        let mut owned = OwnedTxn::new(TxnId::unnamed(), txn, db.clone(), None)
                            .map_err(|error| TransactionError::execution(error.to_string()))?;
                        within(timeout, async {
                            serve(&db, &request, &mut owned).await?;
                            Ok(job(&mut owned).await)
                        })
                        .await?
                    })
                    .await;
                report_slow_phase("read", "execute", started);
                result
            })
            .await
            .map_err(|error| TransactionError::execution(error.to_string()))?
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl TransactionRegistry for DbTransactionRegistry {
    fn abandon(&self, context: &RequestContext, handle: &TransactionHandle) {
        if let (Ok(owners), Some(id)) = (self.owners(), TxnId::parse(handle)) {
            owners.abandon(id, &self.caller(context));
        }
    }

    async fn begin(&self, readonly: bool) -> query::Result<TransactionHandle> {
        self.begin_as(&RequestContext::ambient(), readonly).await
    }

    async fn begin_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> query::Result<TransactionHandle> {
        self.require_node_acp(context).await?;
        let lease = context
            .remote_peer()
            .map(|peer| self.peers.lease(peer))
            .transpose()?;
        let queued = Instant::now();
        let db = self.db.clone();
        let broadcaster = self.broadcaster.clone();
        let opened = self
            .owners()
            .map_err(|error| TransactionError::execution(error.to_string()))?
            .begin(self.caller(context), move |id| async move {
                report_slow_phase("begin", "queue", queued);
                let started = Instant::now();
                let result = db.new_txn(readonly).await;
                report_slow_phase("begin", "execute", started);
                let mut txn = result?;
                txn.make_explicit();
                txn.name_handle(id.get());
                Ok(OwnedTxn::new(id, txn, db, broadcaster)?.holding(lease))
            })
            .await
            .map_err(|error| TransactionError::execution(error.to_string()))?;
        let id = opened.map_err(crate::error::transaction_error)?;
        Ok(TransactionHandle::new(id.to_string()))
    }

    async fn run_erased(
        &self,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<TxnOutput>,
    ) -> query::Result<TxnOutput> {
        self.exec_in_txn(&RequestContext::ambient(), handle, timeout, job)
            .await
    }

    async fn run_as_erased(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<TxnOutput>,
    ) -> query::Result<TxnOutput> {
        self.exec_in_txn(context, handle, timeout, job).await
    }

    async fn read_erased(
        &self,
        timeout: Option<Duration>,
        job: TxnJob<TxnOutput>,
    ) -> query::Result<TxnOutput> {
        self.exec_read(&RequestContext::ambient(), timeout, job)
            .await
    }

    async fn read_as_erased(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<TxnOutput>,
    ) -> query::Result<TxnOutput> {
        self.exec_read(context, timeout, job).await
    }

    async fn run<T>(
        &self,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        self.exec_in_txn(&RequestContext::ambient(), handle, timeout, job)
            .await
    }

    async fn run_as<T>(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        self.exec_in_txn(context, handle, timeout, job).await
    }

    async fn read<T>(&self, timeout: Option<Duration>, job: TxnJob<T>) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        self.exec_read(&RequestContext::ambient(), timeout, job)
            .await
    }

    async fn read_as<T>(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> query::Result<T>
    where
        T: MaybeSend + 'static,
    {
        self.exec_read(context, timeout, job).await
    }

    async fn commit(&self, handle: &TransactionHandle) -> query::Result<()> {
        self.commit_as(&RequestContext::ambient(), handle).await
    }

    async fn commit_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> query::Result<()> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let label = handle.to_string();
        let (db, scope) = (self.db.clone(), context.clone());
        let queued = Instant::now();
        self.gated(async {
            let outcome = self
                .owners()
                .map_err(|error| unavailable(error, handle))?
                .outcome_status(id, &self.caller(context));
            if let Some(outcome) = outcome.as_ref() {
                crate::txn::owner::Outcome::store_committing_if_open(outcome);
            }
            self.owners()
                .map_err(|error| unavailable(error, handle))?
                .finish(id, &self.caller(context), move |mut owned, token| {
                    Box::pin(async move {
                        report_slow_phase("commit", "queue", queued);
                        let started = Instant::now();
                        if let Err(error) = owned.require_node_acp(&db, &scope).await {
                            if let Some(outcome) = outcome.as_ref() {
                                crate::txn::owner::Outcome::Aborted.store(outcome);
                            }
                            return Err(commit_error(&label, error));
                        }
                        let result = owned
                            .commit(token)
                            .await
                            .map_err(|error| commit_error(&label, error));
                        if let Some(outcome) = outcome.as_ref() {
                            crate::txn::owner::Outcome::of(&result).store(outcome);
                        }
                        report_slow_phase("commit", "execute", started);
                        result
                    })
                })
                .await
                .map_err(|error| self.commit_unavailable(context, id, error, handle))?
        })
        .await
    }

    async fn commit_detached_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> query::Result<()> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let label = handle.to_string();
        let (db, scope) = (self.db.clone(), context.clone());
        let queued = Instant::now();
        self.gated(async {
            let outcome = self
                .owners()
                .map_err(|error| unavailable(error, handle))?
                .outcome_status(id, &self.caller(context));
            if let Some(outcome) = outcome.as_ref() {
                crate::txn::owner::Outcome::store_committing_if_open(outcome);
            }
            self.owners()
                .map_err(|error| unavailable(error, handle))?
                .finish_detached(id, &self.caller(context), move |mut owned, token| {
                    Box::pin(async move {
                        report_slow_phase("commit", "queue", queued);
                        let started = Instant::now();
                        if let Err(error) = owned.require_node_acp(&db, &scope).await {
                            if let Some(outcome) = outcome.as_ref() {
                                crate::txn::owner::Outcome::Aborted.store(outcome);
                            }
                            return Err(commit_error(&label, error));
                        }
                        let result = owned
                            .commit(token)
                            .await
                            .map_err(|error| commit_error(&label, error));
                        if let Some(outcome) = outcome.as_ref() {
                            crate::txn::owner::Outcome::of(&result).store(outcome);
                        }
                        report_slow_phase("commit", "execute", started);
                        result
                    })
                })
                .await
                .map_err(|error| self.commit_unavailable(context, id, error, handle))?
        })
        .await
    }

    async fn commit_unless_told_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> query::Result<Vec<query::prepared::PreparedInputRequest>> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let label = handle.to_string();
        let (db, scope) = (self.db.clone(), context.clone());
        let queued = Instant::now();
        self.gated_unless_kept(
            async {
                let outcome = self
                    .owners()
                    .map_err(|error| unavailable(error, handle))?
                    .outcome_status(id, &self.caller(context));
                if let Some(outcome) = outcome.as_ref() {
                    crate::txn::owner::Outcome::store_committing_if_open(outcome);
                }
                self.owners()
                    .map_err(|error| unavailable(error, handle))?
                    .finish_unless(id, &self.caller(context), move |mut owned, token| {
                        Box::pin(async move {
                            report_slow_phase("commit", "queue", queued);
                            let started = Instant::now();
                            if let Err(error) = owned.require_node_acp(&db, &scope).await {
                                if let Some(outcome) = outcome.as_ref() {
                                    crate::txn::owner::Outcome::Aborted.store(outcome);
                                }
                                return crate::txn::owner::Ending::Ended(Err(commit_error(
                                    &label, error,
                                )));
                            }
                            let ending = match owned.commit_unless_told(token).await {
                                crate::txn::owner::Ending::Ended(result) => {
                                    let result =
                                        result.map_err(|error| commit_error(&label, error));
                                    if let Some(outcome) = outcome.as_ref() {
                                        crate::txn::owner::Outcome::of(&result).store(outcome);
                                    }
                                    crate::txn::owner::Ending::Ended(result)
                                }
                                crate::txn::owner::Ending::Kept(owned, result) => {
                                    if let Some(outcome) = outcome.as_ref() {
                                        crate::txn::owner::Outcome::Open.store(outcome);
                                    }
                                    crate::txn::owner::Ending::Kept(
                                        owned,
                                        result.map_err(|error| commit_error(&label, error)),
                                    )
                                }
                            };
                            report_slow_phase("commit", "execute", started);
                            ending
                        })
                    })
                    .await
                    .map_err(|error| self.commit_unavailable(context, id, error, handle))?
            },
            |outcome| matches!(outcome, Ok(requests) if !requests.is_empty()),
        )
        .await
    }

    async fn commit_confirmed_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        confirmations: Vec<query::txn::OwnerAnswer>,
    ) -> query::Result<()> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let label = handle.to_string();
        let (db, scope) = (self.db.clone(), context.clone());
        self.gated(async {
            let outcome = self
                .owners()
                .map_err(|error| unavailable(error, handle))?
                .outcome_status(id, &self.caller(context));
            if let Some(outcome) = outcome.as_ref() {
                crate::txn::owner::Outcome::store_committing_if_open(outcome);
            }
            self.owners()
                .map_err(|error| unavailable(error, handle))?
                .finish(id, &self.caller(context), move |mut owned, token| {
                    Box::pin(async move {
                        if let Err(error) = owned.require_node_acp(&db, &scope).await {
                            if let Some(outcome) = outcome.as_ref() {
                                crate::txn::owner::Outcome::Aborted.store(outcome);
                            }
                            return Err(commit_error(&label, error));
                        }
                        let result = owned
                            .commit_confirmed(token, &confirmations)
                            .await
                            .map_err(|error| commit_error(&label, error));
                        if let Some(outcome) = outcome.as_ref() {
                            crate::txn::owner::Outcome::of(&result).store(outcome);
                        }
                        result
                    })
                })
                .await
                .map_err(|error| self.commit_unavailable(context, id, error, handle))?
        })
        .await
    }

    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        let id = context_txn(context)?;
        self.add_collection(context, &id, sdl, if_exists)
            .await
            .map_err(operation_error)
    }

    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> query::Result<Vec<schema::CollectionVersion>> {
        let Some(id) = context.txn() else {
            return self
                .db
                .get_collections_as(context, selector)
                .await
                .map_err(operation_error);
        };
        self.select_collections_in_txn_as(context, &id.to_string(), selector)
            .await
            .map_err(operation_error)
    }

    async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: acp::nac::NodePermission,
    ) -> query::Result<()> {
        match context.txn() {
            Some(id) => {
                self.check_node_access_in_txn_as(context, &id.to_string(), permission)
                    .await
            }
            None => self.db.check_node_access_as(context, permission).await,
        }
        .map_err(operation_error)
    }

    async fn check_node_permissions_as(
        &self,
        context: &RequestContext,
        permissions: &[acp::nac::NodePermission],
    ) -> query::Result<()> {
        match context.txn() {
            Some(id) => {
                self.check_node_permissions_in_txn_as(context, &id.to_string(), permissions)
                    .await
            }
            None => {
                self.db
                    .check_node_permissions_as(context, permissions)
                    .await
            }
        }
        .map_err(operation_error)
    }

    fn nac_enabled(&self) -> bool {
        self.db.nac_manager().is_some()
    }

    async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> query::Result<()> {
        match context.txn() {
            Some(id) => {
                self.check_collection_access_in_txn_as(
                    context,
                    &id.to_string(),
                    collection_id,
                    permission,
                )
                .await
            }
            None => {
                self.db
                    .check_collection_access_as(context, collection_id, permission)
                    .await
            }
        }
        .map_err(operation_error)
    }

    async fn check_collection_permissions_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permissions: &[acp::nac::NodePermission],
    ) -> query::Result<()> {
        match context.txn() {
            Some(id) => {
                self.check_collection_permissions_in_txn_as(
                    context,
                    &id.to_string(),
                    collection_id,
                    permissions,
                )
                .await
            }
            None => {
                self.db
                    .check_collection_permissions_as(context, collection_id, permissions)
                    .await
            }
        }
        .map_err(operation_error)
    }

    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> query::Result<()> {
        let patched = match context.txn() {
            Some(id) => {
                self.patch_collection_in_txn_as(context, &id.to_string(), patch, migration)
                    .await
            }
            None => self.db.patch_collection(context, patch, migration).await,
        };
        patched.map_err(operation_error)
    }

    async fn create_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<schema::IndexedFieldDescription>,
        kind: schema::IndexKind,
    ) -> query::Result<schema::IndexDescription> {
        let id = context_txn(context)?;
        self.create_index_in_txn(context, &id, collection, name, fields, kind)
            .await
            .map_err(operation_error)
    }

    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> query::Result<()> {
        let id = context_txn(context)?;
        self.drop_index_in_txn(context, &id, collection, name)
            .await
            .map_err(operation_error)
    }

    async fn indexes_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> query::Result<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )> {
        let id = context_txn(context)?;
        self.indexes_in_txn(context, &id, collection)
            .await
            .map_err(operation_error)
    }

    async fn all_indexes_in_txn_as(
        &self,
        context: &RequestContext,
    ) -> query::Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        let id = context_txn(context)?;
        self.all_indexes_in_txn(context, &id)
            .await
            .map_err(operation_error)
    }

    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&query::documents::Filter>,
    ) -> query::Result<()> {
        self.db
            .truncate_collection_as(context, name, filter)
            .await
            .map_err(plain_operation_error)
    }

    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> query::Result<usize> {
        DbTransactionRegistry::purge_by_doc_ids_as(self, context, name, doc_ids)
            .await
            .map_err(plain_operation_error)
    }

    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> query::Result<String> {
        let added = match nonce {
            Some(nonce) => {
                self.db
                    .add_dac_policy_with_nonce_as(context, policy, nonce)
                    .await
            }
            None => self.db.add_dac_policy_as(context, policy).await,
        };
        added.map_err(plain_operation_error)
    }

    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> query::Result<Vec<acp::Policy>> {
        self.db
            .list_dac_policies_as(context)
            .await
            .map_err(plain_operation_error)
    }

    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> query::Result<Option<acp::Policy>> {
        self.db
            .get_dac_policy_as(context, policy_id)
            .await
            .map_err(plain_operation_error)
    }

    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> query::Result<acp::LightClientStatus> {
        self.db
            .acp_light_client_status_as(context)
            .await
            .map_err(plain_operation_error)
    }

    async fn nac_status_as(&self, context: &RequestContext) -> query::Result<acp::nac::NacStatus> {
        self.db
            .nac_status_as(context)
            .await
            .map_err(plain_operation_error)
    }

    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> query::Result<Vec<acp::nac::PermissionProvenance>> {
        self.db
            .explain_nac_subject_as(context, subject)
            .await
            .map_err(plain_operation_error)
    }

    async fn disable_nac_as(&self, context: &RequestContext) -> query::Result<()> {
        self.db.disable_nac_as(context).await.map_err(nac_error)
    }

    async fn re_enable_nac_as(&self, context: &RequestContext) -> query::Result<()> {
        self.db.re_enable_nac_as(context).await.map_err(nac_error)
    }

    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        self.db
            .add_nac_actor_relationship_as(context, relation, target_actor)
            .await
            .map_err(nac_error)
    }

    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &query::txn::SourcePermission,
    ) -> query::Result<bool> {
        let id = context
            .txn()
            .ok_or_else(|| TransactionError::operation("an explicit transaction is required"))?;
        let handle = TransactionHandle::new(id.to_string());
        let job = query::txn::source_permission_job(context.clone(), edge.clone())?;
        self.run_as(context, &handle, None, job).await?
    }

    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        self.db
            .delete_nac_actor_relationship_as(context, relation, target_actor)
            .await
            .map_err(nac_error)
    }

    async fn add_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        match context.txn() {
            Some(id) => self
                .change_nac_collection_relationship_in_txn(
                    context,
                    &id.to_string(),
                    crate::nac::NacChange::Add,
                    collection,
                    relation,
                    target_actor,
                )
                .await
                .map_err(nac_txn_error),
            None => self
                .db
                .add_nac_collection_relationship_as(context, collection, relation, target_actor)
                .await
                .map_err(nac_error),
        }
    }

    async fn delete_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> query::Result<bool> {
        match context.txn() {
            Some(id) => self
                .change_nac_collection_relationship_in_txn(
                    context,
                    &id.to_string(),
                    crate::nac::NacChange::Remove,
                    collection,
                    relation,
                    target_actor,
                )
                .await
                .map_err(nac_txn_error),
            None => self
                .db
                .delete_nac_collection_relationship_as(context, collection, relation, target_actor)
                .await
                .map_err(nac_error),
        }
    }

    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> query::Result<()> {
        let Some(id) = context.txn() else {
            return self
                .db
                .set_active_collection_version_as(context, version_id)
                .await
                .map_err(operation_error);
        };
        self.set_collection_active_in_txn_as(context, &id.to_string(), version_id, true)
            .await
            .map(|_| ())
            .map_err(operation_error)
    }

    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> query::Result<String> {
        let config: lens::LensConfig = serde_json::from_str(config).map_err(|e| {
            TransactionError::operation(format!("failed to parse lens config: {e}"))
        })?;
        let transform = match context.txn() {
            Some(id) => {
                self.set_migration_in_txn_as(context, &id.to_string(), config)
                    .await
            }
            None => self.db.set_migration_as(context, config).await,
        };
        transform
            .map(|transform| transform.to_string())
            .map_err(operation_error)
    }

    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> query::Result<String> {
        let transform = match context.txn() {
            Some(id) => {
                self.add_lens_in_txn_as(context, &id.to_string(), config)
                    .await
            }
            None => self.db.add_lens_as(context, config).await,
        };
        transform
            .map(|transform| transform.to_string())
            .map_err(operation_error)
    }

    async fn list_lenses_as(&self, context: &RequestContext) -> query::Result<String> {
        let lenses = match context.txn() {
            Some(id) => self.list_lenses_in_txn_as(context, &id.to_string()).await,
            None => self.db.list_lenses_as(context).await,
        }
        .map_err(operation_error)?;
        // Go's `map[string]model.Lens`: each lens is its modules, in order.
        let lenses: serde_json::Map<String, serde_json::Value> = lenses
            .into_iter()
            .map(|(id, modules)| (id, serde_json::json!({ "Lenses": modules })))
            .collect();
        Ok(serde_json::Value::Object(lenses).to_string())
    }

    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> query::Result<()> {
        let id = context_txn(context)?;
        self.delete_collections_in_txn_as(context, &id, targets, active_only)
            .await
            .map_err(operation_error)
    }

    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> query::Result<schema::CollectionVersion> {
        let id = context_txn(context)?;
        self.set_collection_active_in_txn_as(context, &id, version_id, is_active)
            .await
            .map_err(operation_error)
    }

    async fn verify_block_signature_as(
        &self,
        context: &RequestContext,
        document_acp: std::sync::Arc<dyn acp::DocumentACP>,
        cid: &str,
        public_key: &str,
        key_type: &str,
        caller: &acp::Identity,
    ) -> query::Result<()> {
        let id = context_txn(context)?;
        let key_type = match key_type {
            "ed25519" => crypto::KeyType::Ed25519,
            "secp256k1" => crypto::KeyType::Secp256k1,
            "secp256r1" => crypto::KeyType::Secp256r1,
            other => {
                return Err(
                    TransactionError::operation(format!("unsupported key type: {other}")).into(),
                )
            }
        };
        self.verify_block_signature_in_txn_as(
            context,
            &id,
            document_acp,
            cid,
            public_key,
            key_type,
            caller,
        )
        .await
        .map_err(operation_error)
    }

    async fn discard(&self, handle: &TransactionHandle) -> query::Result<()> {
        self.discard_as(&RequestContext::ambient(), handle).await
    }

    async fn discard_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> query::Result<()> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        let label = handle.to_string();
        let outcome = self
            .owners()
            .map_err(|error| unavailable(error, handle))?
            .outcome_status(id, &self.caller(context));
        self.owners()
            .map_err(|error| unavailable(error, handle))?
            .finish(id, &self.caller(context), move |owned, _token| {
                Box::pin(async move {
                    owned
                        .discard()
                        .inspect(|()| {
                            if let Some(outcome) = outcome.as_ref() {
                                crate::txn::owner::Outcome::Aborted.store(outcome);
                            }
                        })
                        .inspect_err(|_| {
                            if let Some(outcome) = outcome.as_ref() {
                                crate::txn::owner::Outcome::Aborted.store(outcome);
                            }
                        })
                        .map_err(|error| {
                            query::QueryError::from(TransactionError::execution(format!(
                                "discard error for transaction '{label}': {error}"
                            )))
                        })
                })
            })
            .await
            .map_err(|error| unavailable(error, handle))?
    }

    async fn outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> query::Result<TransactionOutcome> {
        self.require_node_acp(context).await?;
        let id = TxnId::parse(handle).ok_or_else(|| {
            TransactionError::not_found(format!("transaction '{handle}' not found"))
        })?;
        self.owners()
            .map_err(|error| unavailable(error, handle))?
            .outcome(id, &self.caller(context))
            .map(|outcome| match outcome {
                crate::txn::owner::Outcome::Open => TransactionOutcome::Open,
                crate::txn::owner::Outcome::Committing => TransactionOutcome::Committing,
                crate::txn::owner::Outcome::Committed => TransactionOutcome::Committed,
                crate::txn::owner::Outcome::Aborted => TransactionOutcome::Aborted,
                crate::txn::owner::Outcome::Indeterminate => TransactionOutcome::Indeterminate,
            })
            .ok_or_else(|| {
                TransactionError::not_found(format!("transaction '{handle}' not found")).into()
            })
    }
}

/// A commit that lost a write conflict is a typed, retryable conflict; a
/// failure while the engine made it durable stays typed, so it reports that
/// the commit may have landed. Every other failure refused the commit before
/// anything of it was durable, so it reports `aborted`, the outcome the
/// registry retains for it (`defra.txn.commit_outcome.not_committed`).
fn commit_error(handle: &str, error: crate::error::Error) -> query::QueryError {
    let error = match error {
        crate::Error::QueryBoundary(source) | crate::Error::Transaction(source) => return source,
        // The refusal in its own words, as every other request gets it.
        error @ crate::Error::DevelopmentModeRequired(operation) if operation.is_remote() => {
            return TransactionError::commit_refused(error.to_string()).into()
        }
        error => error,
    };
    let message = format!("commit error for transaction '{handle}': {error}");
    if error.is_txn_conflict() {
        TransactionError::conflict(message)
    } else {
        match crate::error::transaction_error(error) {
            query::QueryError::Transaction(TransactionError::Storage(storage::Error::Io(
                cause,
            ))) => TransactionError::Storage(storage::Error::Io(
                cause
                    .before_commit()
                    .with_context(format!("commit error for transaction '{handle}'")),
            )),
            query::QueryError::Transaction(TransactionError::Storage(
                storage::Error::WalLatched(cause),
            )) => TransactionError::Storage(storage::Error::WalLatched(
                cause.with_context(format!("commit error for transaction '{handle}'")),
            )),
            query::QueryError::Transaction(
                indeterminate @ TransactionError::Storage(storage::Error::CommitIndeterminate(_)),
            ) => indeterminate,
            _ => TransactionError::commit_refused(message),
        }
    }
    .into()
}

/// The transaction `context` runs in, as the text the registry's tables key
/// on; a context without one names no transaction.
fn context_txn(context: &RequestContext) -> query::Result<String> {
    context
        .txn()
        .map(|id| id.to_string())
        .ok_or_else(|| TransactionError::not_found("the request carries no transaction").into())
}

/// Refuses `context` while node access control, which it requires, is off in
/// `owned`: every statement decides on the status its own transaction reads.
async fn serve(db: &DB, context: &RequestContext, owned: &mut OwnedTxn) -> query::Result<()> {
    owned
        .require_node_acp(db, context)
        .await
        .map_err(operation_error)
}

/// A refused or failed operation in the words the core gave it.
fn plain_operation_error(error: crate::Error) -> query::QueryError {
    match error {
        error @ crate::Error::DevelopmentModeRequired(_) => operation_error(error),
        other => TransactionError::operation(other.to_string()).into(),
    }
}

/// A NAC write that lost every try as a conflict, so the caller may run it
/// again; any other failure in the words the core gave it.
fn nac_error(error: crate::Error) -> query::QueryError {
    let error = match crate::NodeAcpError::from(error) {
        crate::NodeAcpError::Db(error @ crate::Error::DevelopmentModeRequired(_)) => {
            return operation_error(error)
        }
        error => error,
    };
    match error.is_conflict() {
        true => TransactionError::conflict(error.to_string()),
        false => TransactionError::operation(error.to_string()),
    }
    .into()
}

fn nac_txn_error(error: crate::Error) -> query::QueryError {
    match error {
        crate::Error::TransactionNotFound(message) => TransactionError::not_found(message).into(),
        other => nac_error(other),
    }
}

/// A refused operation inside a transaction, in the words the core gave it;
/// a missing or foreign transaction keeps its own variant, and an invalid
/// operation its own, so its status never depends on the words of a name in it.
/// The other refusals are told apart by their words.
fn operation_error(error: crate::error::Error) -> query::QueryError {
    match error {
        invalid @ (crate::error::Error::InvalidPatch(_)
        | crate::error::Error::InvalidSchemaPatch(_)
        | crate::error::Error::InvalidDocument(_)
        | crate::error::Error::VectorDimensionMismatch(_)
        | crate::error::Error::InvalidCollectionName(_)
        | crate::error::Error::CollectionVersionIDEmpty
        | crate::error::Error::ExplicitTxnMustUseForce
        | crate::error::Error::UnsafePolicyTransition(_)) => {
            TransactionError::invalid(invalid.to_string())
        }
        crate::Error::QueryBoundary(source) | crate::Error::Transaction(source) => return source,
        error @ crate::Error::DevelopmentModeRequired(operation) if operation.is_remote() => {
            return crate::error::node_acp_refusal(error)
        }
        crate::error::Error::TransactionNotFound(message) => TransactionError::not_found(message),
        crate::error::Error::AddCollection(crate::AddCollectionError::UnsupportedFieldType(
            refusals,
        )) => TransactionError::UnsupportedFieldType(refusals),
        other => TransactionError::operation(other.to_string()),
    }
    .into()
}

impl DbTransactionRegistry {
    /// Whether `context` may create an index on `collection` in its
    /// transaction: asked before a request that names no index that can be
    /// built is refused, so a caller without access learns only that.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "answers in the query engine's own error, as the engine's transaction operations do"
        )
    )]
    pub async fn check_index_create_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> query::Result<()> {
        let id = context_txn(context)?;
        self.check_index_create_in_txn(context, &id, collection)
            .await
            .map_err(operation_error)
    }
}

#[cfg(test)]
mod operation_error_tests {
    use query::{QueryError, TransactionError};

    use super::operation_error;

    /// An invalid operation is not told apart by the words of the name it
    /// holds: a name that reads as a missing thing is still an invalid one.
    #[test]
    #[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
    fn an_invalid_operation_keeps_its_kind_whatever_a_name_in_it_says() {
        for name in ["not found", "already exists", "permission denied"] {
            let message =
                format!("Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but \"{name}\" does not.");
            for error in [
                crate::Error::InvalidPatch(message.clone()),
                crate::Error::InvalidDocument(message.clone()),
                crate::Error::InvalidCollectionName(message.clone()),
                crate::Error::UnsafePolicyTransition(message.clone()),
            ] {
                let text = error.to_string();
                match operation_error(error) {
                    QueryError::Transaction(TransactionError::Invalid(answered)) => {
                        assert_eq!(answered, text, "{name}");
                    }
                    other => panic!("{name}: answered as {other:?}"),
                }
            }
        }
    }
}

#[cfg(test)]
mod commit_error_tests {
    use defra_core::CommitOutcome;

    use super::{commit_error, TransactionError};
    use crate::txn::owner::Outcome;

    /// Every commit failure that is not indeterminate was refused before
    /// anything was durable: its answer says `aborted`, as the outcome the
    /// registry retains for it does (`defra.txn.commit_outcome.not_committed`).
    #[test]
    fn a_commit_refusal_answers_aborted_as_its_retained_outcome_does() {
        let io = || storage::Error::from(std::io::Error::from_raw_os_error(5));
        for (error, outcome, retained) in [
            (
                crate::error::Error::Storage(storage::Error::DBClosed),
                CommitOutcome::NotCommitted,
                Outcome::Aborted,
            ),
            (
                crate::error::Error::Datastore(datastore::Error::Storage(storage::Error::Backend(
                    "content mismatch".into(),
                ))),
                CommitOutcome::NotCommitted,
                Outcome::Aborted,
            ),
            (
                crate::error::Error::TxnNotActive,
                CommitOutcome::NotCommitted,
                Outcome::Aborted,
            ),
            (
                crate::error::Error::Storage(io()),
                CommitOutcome::NotCommitted,
                Outcome::Aborted,
            ),
            (
                crate::error::Error::Storage(io().at_commit()),
                CommitOutcome::Indeterminate,
                Outcome::Indeterminate,
            ),
            (
                crate::error::Error::Storage(storage::Error::TxnConflict),
                CommitOutcome::NotCommitted,
                Outcome::Aborted,
            ),
        ] {
            let label = error.to_string();
            let error = commit_error("1", error);
            assert_eq!(error.commit_outcome(), Some(outcome), "{label}");
            assert_eq!(Outcome::of(&Err::<(), _>(error)), retained, "{label}");
        }
    }

    /// A commit another node asked for, refused as node access control is off,
    /// keeps the refusal's own words and says that nothing was committed; no
    /// other operation's refusal is taken for one.
    #[test]
    fn a_peers_commit_is_refused_in_the_words_of_the_refusal() {
        use crate::DevelopmentOperation::{Dump, P2pApi, P2pManagement};
        let refusal =
            |operation| commit_error("1", crate::error::Error::DevelopmentModeRequired(operation));
        for operation in [P2pApi, P2pManagement] {
            let error = refusal(operation);
            assert!(
                matches!(
                    &error,
                    query::QueryError::Transaction(TransactionError::CommitRefused(message))
                        if message == operation.refusal()
                ),
                "{error:?}"
            );
            assert_eq!(error.commit_outcome(), Some(CommitOutcome::NotCommitted));
        }
        assert!(!matches!(
            refusal(Dump),
            query::QueryError::Transaction(TransactionError::CommitRefused(message))
                if message == Dump.refusal()
        ));
    }
}
