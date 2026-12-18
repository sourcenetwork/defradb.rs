//! A caller-composed sequence of GraphQL requests, replayed as one write.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::RequestContext;
use identity::Did;
use regolith::sync::OnceCell;
use serde_json::Value;

use crate::error::{QueryError, Result, TransactionError};
use crate::executor::{
    AtomicOperation, QueryExecutor, QueryRequest, QueryResponse, QueryResponseError,
};
use crate::fetcher::CollectionProvider;
use crate::mutator::{DocMutator, MutationBatchOperation};
use crate::prepared::PreparedMutations;
use crate::query_parse::ParsedOperation;
use crate::txn::{
    AcpRegistrationProjection, TransactionContext, TransactionHandle, TransactionRegistry,
};

use super::executor::convert_variables;
use super::turn::{TurnInputs, Turned};
use super::{DocFetcher, QueryRunner};

/// Only a missing input returns to the edge. Commit conflicts stay inside the
/// batch controller; its next attempt gets the same memo and request time.
#[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
pub(crate) async fn drive_atomic(
    executor: &dyn QueryExecutor,
    context: RequestContext,
    operation: AtomicOperation,
) -> Result<Value> {
    let context = context.or_ambient();
    if context.txn().is_some() {
        return Err(TransactionError::not_supported(
            "an atomic operation cannot start inside an explicit transaction",
        )
        .into());
    }
    let mut prepared = Arc::new(PreparedMutations::default());
    loop {
        authorize(&context)?;
        let input = match executor
            .execute_atomic_prepared(context.clone(), operation.clone(), prepared.clone())
            .await
        {
            Err(QueryError::NeedsInput(input)) => input,
            result => return result,
        };
        // There is no standalone GraphQL text to prepare: the callback chose
        // this request from its reads. Only its actor and context are needed.
        let request = QueryRequest::new("")
            .with_identity(actor(&context)?)
            .with_context(context.clone());
        prepared = executor
            .resolve_retry_input(&request, Some(prepared), &input)
            .await?
            .ok_or_else(|| {
                QueryError::execution("retry input resolution returned no preparation capsule")
            })?;
    }
}

fn actor(context: &RequestContext) -> Result<Option<Did>> {
    context
        .identity()
        .map(Did::new)
        .transpose()
        .map_err(|_| QueryError::permission_denied("invalid atomic operation identity"))
}

fn authorize(context: &RequestContext) -> Result<()> {
    if !context.authorization_valid_now() {
        return Err(QueryError::permission_denied(
            "request authorization expired before dispatch",
        ));
    }
    Ok(())
}

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub(super) async fn run_atomic_batch(
        &self,
        context: RequestContext,
        operation: AtomicOperation,
        prepared: Arc<PreparedMutations>,
    ) -> Result<Value> {
        let mutator = self.mutator.as_ref().ok_or_else(|| {
            QueryError::execution("mutations require a mutator; call with_mutator() first")
        })?;
        let mutator = mutator
            .with_prepared_inputs(prepared.inputs.clone())
            .unwrap_or_else(|| mutator.clone());
        let batch = mutator.begin_batch().await?.ok_or_else(|| {
            QueryError::execution("atomic operations require a transaction-capable mutator")
        })?;
        let identity = actor(&context)?;
        let runner = Arc::new(self.for_request(context));
        let run: MutationBatchOperation = Arc::new(move |mutator, fetcher| {
            let operation = operation.clone();
            let runner = runner.clone();
            let identity = identity.clone();
            let prepared = prepared.clone();
            Box::pin(async move {
                authorize(&runner.context())?;
                let provider = fetcher.transaction_collection_provider()?;
                if let Some(version_id) = runner.context().collection_version() {
                    let version = provider
                        .as_ref()
                        .unwrap_or(&runner.collection_provider)
                        .get_collection_by_version_id(version_id)
                        .await?
                        .ok_or_else(|| {
                            QueryError::execution(format!(
                                "collection version '{version_id}' not found"
                            ))
                        })?;
                    mutator.pin_collection((*version).clone())?;
                }
                let attempt = Arc::new(Attempt {
                    runner,
                    identity,
                    prepared,
                    mutator,
                    fetcher,
                    provider,
                    failed: OnceCell::new(),
                });
                let result = operation(attempt.clone()).await;
                let attempt = Arc::try_unwrap(attempt).map_err(|_| {
                    QueryError::execution("atomic operation retained its attempt executor")
                })?;
                // The caller may have translated the response to a protocol
                // error, or ignored it. Neither may hide an input miss or let
                // a partially executed statement commit.
                if let Some(error) = attempt.failed.get() {
                    if let Some(input) = error.retry_input() {
                        return Err(QueryError::NeedsInput(input.clone()));
                    }
                    result?;
                    return Err(QueryError::execution(error.message.clone()));
                }
                result
            })
        });
        batch.run(run).await
    }
}

struct Attempt<F, R>
where
    F: DocFetcher,
    R: TransactionRegistry,
{
    runner: Arc<QueryRunner<F, R>>,
    identity: Option<Did>,
    prepared: Arc<PreparedMutations>,
    mutator: Arc<dyn DocMutator>,
    fetcher: Arc<dyn DocFetcher>,
    provider: Option<Arc<dyn CollectionProvider>>,
    failed: OnceCell<QueryResponseError>,
}

impl<F, R> TransactionContext for Attempt<F, R>
where
    F: DocFetcher,
    R: TransactionRegistry,
{
    fn id(&self) -> &str {
        "implicit batch"
    }

    fn is_readonly(&self) -> bool {
        false
    }

    fn doc_fetcher(&self) -> Arc<dyn DocFetcher> {
        self.fetcher.clone()
    }

    fn doc_mutator(&self) -> Option<Arc<dyn DocMutator>> {
        Some(self.mutator.clone())
    }

    fn collection_provider(&self) -> Option<Arc<dyn CollectionProvider>> {
        self.provider.clone()
    }

    fn acp_registration_projection(&self) -> Option<Arc<AcpRegistrationProjection>> {
        self.mutator.acp_registration_projection()
    }
}

impl<F, R> Attempt<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    async fn statement(&self, mut request: QueryRequest) -> Result<QueryResponse> {
        authorize(&request.context)?;
        request.context = self.runner.context().into_owned();
        authorize(&request.context)?;
        if request.identity.is_some() && request.identity != self.identity {
            return Err(QueryError::permission_denied(
                "an atomic operation cannot change its caller",
            ));
        }
        request.identity.clone_from(&self.identity);
        let variables = convert_variables(&request.variables);
        let parsed = match &self.provider {
            Some(provider) if request.parsed.is_none() && request.query.contains('$') => {
                self.runner
                    .with_collection_provider(provider.clone())
                    .checked_operation(&request, variables.as_ref())
                    .await?
            }
            _ => {
                self.runner
                    .checked_operation(&request, variables.as_ref())
                    .await?
            }
        };
        // A predicate read can decide a later write, including on a miss.
        let decides = matches!(&parsed, ParsedOperation::Query { .. })
            || matches!(&parsed, ParsedOperation::Export(plan) if !plan.is_mutation());
        self.fetcher.set_scans_validated(decides);
        match self
            .runner
            .lent(
                self,
                parsed,
                request,
                variables,
                TurnInputs::Atomic(&self.prepared),
                None,
            )
            .await?
        {
            Turned::Done(response) => Ok(response),
            Turned::NeedsInput(input, _) => Err(QueryError::NeedsInput(input)),
        }
    }
}

fn no_handle() -> QueryError {
    TransactionError::not_supported("an atomic attempt has no explicit transaction handle").into()
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<F, R> QueryExecutor for Attempt<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    async fn execute(&self, request: QueryRequest) -> QueryResponse {
        if let Some(error) = self.failed.get() {
            return QueryResponse::error(error.clone());
        }
        let response = self.statement(request).await.unwrap_or_else(|error| {
            QueryResponse::error(QueryResponseError::from_query_error(error))
        });
        if let Some(error) = response.errors.first() {
            let _ = self.failed.set(error.clone());
        }
        response
    }

    async fn execute_in_txn(&self, _: QueryRequest, _: &TransactionHandle) -> QueryResponse {
        QueryResponse::error(QueryResponseError::from_query_error(no_handle()))
    }

    async fn begin_txn(&self, _: bool) -> Result<TransactionHandle> {
        Err(no_handle())
    }

    async fn commit_txn(&self, _: &TransactionHandle) -> Result<()> {
        Err(no_handle())
    }

    async fn discard_txn(&self, _: &TransactionHandle) -> Result<()> {
        Err(no_handle())
    }

    fn abandon_txn(&self, _: &TransactionHandle) {
        // No handle belongs to an attempt; only its batch may discard it.
    }

    async fn schema(&self) -> Result<String> {
        match &self.provider {
            Some(provider) => {
                self.runner
                    .with_collection_provider(provider.clone())
                    .schema()
                    .await
            }
            None => self.runner.schema().await,
        }
    }
}
