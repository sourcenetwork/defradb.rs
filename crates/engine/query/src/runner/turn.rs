//! Running one request on a transaction's turn, where the transaction lives.
//!
//! The edge submits the request to the registry ([`TransactionRegistry::run`]
//! for an explicit transaction, [`TransactionRegistry::read`] for a
//! standalone query's snapshot) and waits for one answer. On the transaction's
//! side the request parses, opens its statement when it writes, borrows the
//! transaction for its handles, runs, drops every handle and closes the
//! statement. A remote input the statement needs (an embedding, a KMS key) is
//! never fetched there: the statement ends undone, the edge fetches the
//! input, and submits the request again with the input in its memo.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Utc};
use identity::Did;

use crate::error::{QueryError, TransactionError};
use crate::executor::{GqlWarning, QueryRequest, QueryResponse, QueryResponseError};
use crate::mutator::DocMutator;
use crate::prepared::{PreparedInputMemo, PreparedInputRequest, PreparedMutations};
use crate::query_parse::{validate_operation, ParsedOperation};
use crate::sagax_bridge::remembered::RememberedQuery;
use crate::txn::{txn_job, TransactionContext, TransactionRegistry, TxnJob, TxnTurn, WriteOutcome};

use super::executor::{check_nac_scoped, convert_variables};
use super::nac_scope::{checks_for_operation, CheckScope, ScopedCheck};
use super::remote_authority::remote_write_authority;
use super::{DocFetcher, QueryRunner};

/// How one run of a request on a transaction ended.
pub(super) enum Turned {
    /// It answered.
    Done(QueryResponse),
    /// Its statement needs a remote input, and was undone: fetch the input
    /// and run the request again. The transaction's mutator comes along to
    /// fetch it with when the runner has none of its own.
    NeedsInput(PreparedInputRequest, Option<Arc<dyn DocMutator>>),
}

/// An engine-owned batch shares one input memo and time across all statements
/// and attempts. A transaction turn instead owns the inputs for one statement.
pub(super) enum TurnInputs<'request> {
    Statement(PreparedInputMemo, Option<DateTime<FixedOffset>>),
    Atomic(&'request PreparedMutations),
}

/// How a run of a request begins.
pub(super) enum Start {
    /// From the request's text.
    Text,
    /// From the request already parsed.
    Parsed(ParsedOperation),
    /// From a query remembered for the request's text.
    Remembered(Arc<RememberedQuery>),
}

/// The caller a request acts as: the one it names, or the one its context
/// names when it names none.
pub(super) fn request_actor(request: &QueryRequest) -> Option<Did> {
    request.identity.clone().or_else(|| {
        request
            .context
            .identity()
            .and_then(|value| Did::new(value).ok())
    })
}

/// Delegated observations must never fall back to a detached node check.
pub(super) async fn turn_node_permission(
    fetcher: &dyn DocFetcher,
    identity: &Did,
    permissions: &[acp::nac::NodePermission],
    require_bound: bool,
) -> crate::error::Result<Option<acp::nac::NodeDecision>> {
    if require_bound {
        fetcher
            .check_bound_node_permissions(identity, permissions, false)
            .await
    } else {
        fetcher.check_node_permissions(identity, permissions).await
    }
}

/// Node authorization for `permissions` on `scope` as a lent turn decides it:
/// through the verified check when the request requires transactional
/// authority, otherwise through the bound or ordinary transaction check.
async fn lent_scoped_permission(
    fetcher: &dyn DocFetcher,
    scope: &CheckScope,
    identity: &Did,
    permissions: &[acp::nac::NodePermission],
    require_authority: bool,
    require_bound: bool,
) -> crate::error::Result<Option<acp::nac::NodeDecision>> {
    match scope {
        CheckScope::Collection(collection_id) => {
            if require_authority {
                fetcher
                    .check_verified_collection_permissions(collection_id, identity, permissions)
                    .await
            } else if require_bound {
                fetcher
                    .check_bound_collection_permissions(collection_id, identity, permissions, false)
                    .await
            } else {
                fetcher
                    .check_collection_permissions(collection_id, identity, permissions)
                    .await
            }
        }
        CheckScope::Node => {
            if require_authority {
                fetcher
                    .check_verified_node_permissions(identity, permissions)
                    .await
            } else {
                turn_node_permission(fetcher, identity, permissions, require_bound).await
            }
        }
    }
}

/// A certified provider is already bound to the row transaction. Only ordinary
/// queries may ask the fetcher to choose a provider on their behalf.
pub(super) async fn turn_acp(
    fetcher: &dyn DocFetcher,
    original: Arc<dyn acp::DocumentACP>,
    certified: Option<Arc<dyn acp::DocumentACP>>,
) -> crate::error::Result<Arc<dyn acp::DocumentACP>> {
    match certified {
        Some(provider) => Ok(provider),
        None => fetcher.scoped_acp(original).await,
    }
}

/// The authenticated principal and certified ACP for a delegated read turn.
pub(super) struct DelegatedAuthority {
    pub identity: Did,
    pub acp: Arc<dyn acp::DocumentACP>,
}

/// A request that did not parse or validate, in the error's own words.
/// A parse failure always means the request is invalid; a validation failure
/// only when its error says so, since validation also reads collections.
fn request_error(error: &QueryError, invalid_request: bool) -> QueryResponse {
    QueryResponse::error(
        QueryResponseError::new(error.to_string()).with_invalid_request(invalid_request),
    )
}

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    /// The runner's deadline for one run, `None` for none.
    pub(super) fn deadline(&self) -> Option<Duration> {
        (self.query_timeout > 0).then(|| Duration::from_secs(self.query_timeout))
    }

    /// Runs `request` through `submit` (a registry call that runs a job where
    /// the transaction lives) until it answers, fetching at the edge every
    /// remote input a run asks for, in the context of the request this
    /// runner serves. `parsed`, the request already parsed, serves the first
    /// run; a run after an input parses the request again.
    pub(super) async fn drive<Submit, Fut>(
        &self,
        request: &QueryRequest,
        mut start: Start,
        submit: Submit,
    ) -> crate::Result<QueryResponse>
    where
        Submit: DriveCallback<Fut>,
        Fut: std::future::Future<Output = crate::Result<Turned>>,
    {
        let inputs = PreparedInputMemo::default();
        // One time for every attempt of this request, parsed here or not.
        let request_time = Some(Utc::now().fixed_offset());
        // Inputs are fetched as the identity acting in the request, the one
        // its runs act as, not the transaction's.
        let acting = self.for_caller(request.identity.as_ref());
        loop {
            if !request.context.authorization_valid_now() {
                return Ok(QueryResponse::error(QueryResponseError::from_query_error(
                    QueryError::permission_denied("request authorization expired before dispatch"),
                )));
            }
            let runner = self.scoped_runner(self.acp.clone());
            let attempt = request.clone();
            let memo = inputs.clone();
            let start = std::mem::replace(&mut start, Start::Text);
            let job = txn_job(move |turn| {
                Box::pin(async move {
                    runner
                        .run_turn_with_delegation(turn, attempt, memo, start, None, request_time)
                        .await
                })
            });
            let (input, txn_mutator) = match submit(job).await? {
                Turned::Done(response) => return Ok(response),
                Turned::NeedsInput(input, txn_mutator) => (input, txn_mutator),
            };
            let mut resolver = acting.scoped_runner(acting.acp.clone());
            resolver.mutator = self.mutator.clone().or(txn_mutator);
            if let Err(error) = inputs
                .answer_wave(&input, |wave| resolver.resolve_wave(&inputs, wave))
                .await
            {
                return Ok(QueryResponse::error(QueryResponseError::from_query_error(
                    error,
                )));
            }
        }
    }

    /// One run of `request` on `turn`: parse (unless `start` already holds
    /// the parse), open the statement when it writes, run with the
    /// transaction lent, close the statement.
    #[cfg(test)]
    pub(super) async fn run_turn(
        &self,
        turn: &mut dyn TxnTurn,
        request: QueryRequest,
        inputs: PreparedInputMemo,
        start: Start,
    ) -> Turned {
        self.run_turn_with_delegation(turn, request, inputs, start, None, None)
            .await
    }

    /// `Self::run_turn` under `delegation`, with the request's time when
    /// its caller fixed one.
    pub(super) async fn run_turn_with_delegation(
        &self,
        turn: &mut dyn TxnTurn,
        request: QueryRequest,
        inputs: PreparedInputMemo,
        start: Start,
        delegation: Option<DelegatedAuthority>,
        request_time: Option<DateTime<FixedOffset>>,
    ) -> Turned {
        let parsed = match start {
            Start::Remembered(remembered) => {
                if delegation.is_none() {
                    if let Some(response) =
                        self.answer_remembered(turn, &request, &remembered).await
                    {
                        return Turned::Done(response);
                    }
                }
                None
            }
            Start::Parsed(parsed) => Some(parsed),
            Start::Text => None,
        };
        let variables = convert_variables(&request.variables);
        let parsed = if parsed.is_none() && request.parsed.is_none() && request.query.contains('$')
        {
            let provider = match turn.context() {
                Ok(context) => context.collection_provider(),
                Err(error) => return Turned::Done(QueryResponse::error(error.to_string())),
            };
            let mut validation_runner = self.scoped_runner(self.acp.clone());
            if let Some(provider) = provider {
                validation_runner.collection_provider = provider;
            }
            validation_runner
                .checked_operation(&request, variables.as_ref())
                .await
        } else {
            parsed.map_or_else(
                || request.operation(variables.as_ref(), self.query_limits),
                Ok,
            )
        };
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                return Turned::Done(QueryResponse::error(QueryResponseError::from_query_error(
                    error,
                )));
            }
        };
        let statement = !turn.is_readonly()
            && (matches!(&parsed, ParsedOperation::Mutation { explain: None, .. })
                || matches!(&parsed, ParsedOperation::Export(plan) if plan.is_mutation()));
        if statement {
            if let Err(error) = turn.begin_statement() {
                return Turned::Done(QueryResponse::error(format!(
                    "failed to establish transaction statement savepoint: {error}"
                )));
            }
        }
        // The collection version the request works through is pinned for
        // this turn only, and cleared before the turn ends, so a later request
        // on the transaction sees the active version (proofs/tla/VersionPin.tla).
        let turned = match self.pin_selected_version(turn, &request).await {
            Ok(pinned) => {
                let turned = match turn.context() {
                    Ok(context) => {
                        self.lent(
                            context.as_ref(),
                            parsed,
                            request,
                            variables,
                            TurnInputs::Statement(inputs, request_time),
                            delegation,
                        )
                        .await
                    }
                    Err(error) => Err(error),
                }
                .unwrap_or_else(|error| Turned::Done(QueryResponse::error(error.to_string())));
                match pinned.then(|| turn.pin_collection(None)) {
                    Some(Err(error)) => Turned::Done(QueryResponse::error(format!(
                        "failed to clear the selected collection version: {error}"
                    ))),
                    _ => turned,
                }
            }
            Err(refused) => Turned::Done(refused),
        };
        if statement {
            let keep = matches!(&turned, Turned::Done(response) if response.errors.is_empty());
            if let Err(error) = turn.end_statement(keep) {
                return Turned::Done(QueryResponse::error(format!(
                    "failed to finish transaction statement savepoint: {error}"
                )));
            }
        }
        turned
    }

    /// Pins the collection version `request` works through, if it names one,
    /// for this turn, and says whether it pinned; the response that refuses
    /// the request when the version cannot be found or pinned.
    async fn pin_selected_version(
        &self,
        turn: &mut dyn TxnTurn,
        request: &QueryRequest,
    ) -> std::result::Result<bool, QueryResponse> {
        let Some(version_id) = request.context.collection_version() else {
            return Ok(false);
        };
        let provider = if turn.is_readonly() {
            turn.context()
                .map_err(|error| QueryResponse::error(error.to_string()))?
                .collection_provider()
                .unwrap_or_else(|| self.collection_provider.clone())
        } else {
            self.collection_provider.clone()
        };
        let version = provider
            .get_collection_by_version_id(version_id)
            .await
            .map_err(|error| QueryResponse::error(error.to_string()))?
            .ok_or_else(|| {
                QueryResponse::error(format!("collection version '{version_id}' not found"))
            })?;
        turn.pin_collection(Some((*version).clone()))
            .map_err(|error| QueryResponse::error(error.to_string()))?;
        Ok(true)
    }

    /// The refusal node access control gives `actor` for `checks`, or `None`
    /// when every check lets the request through.
    pub(super) async fn refused_by_node_access(
        &self,
        fetcher: &dyn DocFetcher,
        actor: &Option<Did>,
        checks: &[ScopedCheck],
        require_authority: bool,
        require_bound_nac: bool,
    ) -> Option<QueryResponse> {
        if checks.is_empty() {
            return None;
        }
        let nac_identity = actor.clone().unwrap_or_else(Did::wildcard);
        // Go's order, decided in one evaluation per scoped check, so a refused
        // write names the first permission it lacks, as the same write outside
        // a transaction does.
        for check in checks {
            let nac_check = lent_scoped_permission(
                fetcher,
                &check.scope,
                &nac_identity,
                &check.permission.go_order(),
                require_authority,
                require_bound_nac,
            )
            .await;
            match nac_check {
                // A refusal, read or write, is Go's error naming the first
                // missing permission, as in autocommit.
                Ok(Some(acp::nac::NodeDecision::Refused(denied))) => {
                    return Some(super::executor::not_authorized(denied));
                }
                Ok(Some(acp::nac::NodeDecision::Granted)) => {}
                Ok(None) if require_bound_nac || require_authority => {
                    return Some(QueryResponse::error(
                        "transaction-bound node authorization is unavailable",
                    ));
                }
                Ok(None) => {
                    if let Some(refusal) = check_nac_scoped(self, actor, check).await {
                        return Some(refusal);
                    }
                }
                Err(error) => return Some(QueryResponse::error(error.to_string())),
            }
        }
        None
    }

    /// Whether the actor `fetcher` decides for holds `get-collection`
    /// node-wide, which allows every collection: a backstop could then refuse
    /// nothing the node arm permits, so none is installed. Decided in the
    /// fetcher's own transaction.
    pub(super) async fn holds_node_wide_get_collection(
        &self,
        fetcher: &dyn DocFetcher,
        actor: &Option<Did>,
        require_bound_nac: bool,
    ) -> bool {
        matches!(
            turn_node_permission(
                fetcher,
                &actor.clone().unwrap_or_else(Did::wildcard),
                &[acp::nac::NodePermission::CollectionGet],
                require_bound_nac,
            )
            .await,
            Ok(Some(acp::nac::NodeDecision::Granted))
        )
    }

    /// The part of a run that holds the transaction: every handle it makes
    /// is dropped when it returns.
    pub(super) async fn lent(
        &self,
        txn_ctx: &dyn TransactionContext,
        parsed: ParsedOperation,
        request: QueryRequest,
        variables: Option<rapidhash::RapidHashMap<String, serde_json::Value>>,
        inputs: TurnInputs<'_>,
        delegation: Option<DelegatedAuthority>,
    ) -> crate::Result<Turned> {
        let (inputs, request_time, prepared) = match inputs {
            TurnInputs::Statement(inputs, time) => (inputs, time, None),
            TurnInputs::Atomic(batch) => {
                (batch.inputs.clone(), Some(batch.request_time), Some(batch))
            }
        };
        let require_authority = request.context.transactional_authority_required();
        if require_authority
            && matches!(&parsed, ParsedOperation::Export(plan) if plan.is_mutation())
        {
            return Ok(Turned::Done(QueryResponse::error(
                "verified mutation requires statically known inputs",
            )));
        }
        // The transaction's own provider, so its uncommitted schemas are visible.
        let txn_provider = match txn_ctx.collection_provider() {
            Some(provider) => provider,
            None if require_authority => {
                return Ok(Turned::Done(QueryResponse::error(
                    "transaction-bound schema is unavailable for verified mutation",
                )))
            }
            None => self.collection_provider.clone(),
        };

        // Validate that all referenced collections exist before execution.
        let graphql_text = request.parsed.is_none();
        if let Err(error) = validate_operation(
            &parsed,
            txn_provider.as_ref(),
            graphql_text,
            request.checks_filter_shapes(),
        )
        .await
        {
            return Ok(Turned::Done(request_error(
                &error,
                error.is_invalid_request(),
            )));
        }

        let require_bound_nac = delegation.is_some();
        let (nac_actor, bound_acp) = match delegation {
            Some(delegation) => (Some(delegation.identity), Some(delegation.acp)),
            None => (request_actor(&request), None),
        };
        let fetcher = txn_ctx.doc_fetcher();
        let mut backstop = None;
        if require_authority || require_bound_nac || fetcher.nac_enabled() {
            let walked = match checks_for_operation(&parsed, txn_provider.as_ref()).await {
                Ok(walked) => walked,
                // A collection the provider could not be asked about fails the
                // request with the provider's error, never as a refusal.
                Err(error) => {
                    return Ok(Turned::Done(QueryResponse::error(
                        QueryResponseError::from_query_error(error),
                    )))
                }
            };
            if let Some(refusal) = self
                .refused_by_node_access(
                    fetcher.as_ref(),
                    &nac_actor,
                    walked.checks(),
                    require_authority,
                    require_bound_nac,
                )
                .await
            {
                return Ok(Turned::Done(refusal));
            }
            // The walk's decided set, unless this turn requires a verified
            // authority (decided on the node alone) or the caller holds a
            // node-wide `get-collection`, which allows every collection. The
            // probe runs only when the walk left a set to enforce.
            if !require_authority {
                backstop = self.installable_backstop(&walked);
                if backstop.is_some()
                    && self
                        .holds_node_wide_get_collection(
                            fetcher.as_ref(),
                            &nac_actor,
                            require_bound_nac,
                        )
                        .await
                {
                    backstop = None;
                }
            }
        }

        let bound_acp = if require_authority {
            let mut enforcing = false;
            if let ParsedOperation::Mutation { mutations, .. } = &parsed {
                for mutation in mutations {
                    match txn_provider.get_collection(&mutation.collection_name).await {
                        // The governing policy, not the record's own: a
                        // mutation through a policy-less version of a bound
                        // collection is still gated, as its read is
                        // (`defra.acp.bind_existing`).
                        Ok(Some(collection)) => {
                            enforcing |= match txn_provider
                                .effective_policy_for_version(&collection)
                                .await
                            {
                                Ok(policy) => policy.is_some(),
                                Err(error) => {
                                    return Ok(Turned::Done(QueryResponse::error(
                                        error.to_string(),
                                    )))
                                }
                            };
                        }
                        Ok(None) => {
                            return Ok(Turned::Done(QueryResponse::error(
                                "transaction-bound collection is unavailable",
                            )))
                        }
                        Err(error) => {
                            return Ok(Turned::Done(QueryResponse::error(error.to_string())))
                        }
                    }
                }
            }
            if enforcing {
                match fetcher.transaction_acp(self.acp.clone()).await {
                    Ok(Some(acp)) => Some(acp),
                    // A provider that cannot join the transaction is owed
                    // what the write needs from it, with authority to send it.
                    Ok(None) => {
                        let ParsedOperation::Mutation { mutations, .. } = &parsed else {
                            return Ok(Turned::Done(QueryResponse::error(
                                "transaction-bound document authorization is unavailable",
                            )));
                        };
                        if let Err(error) = remote_write_authority(
                            fetcher.as_ref(),
                            &self.acp,
                            txn_provider.as_ref(),
                            &request,
                            mutations,
                        )
                        .await
                        {
                            return Ok(Turned::Done(QueryResponse::error(
                                QueryResponseError::from_query_error(error),
                            )));
                        }
                        bound_acp
                    }
                    Err(error) => return Ok(Turned::Done(QueryResponse::error(error.to_string()))),
                }
            } else {
                bound_acp
            }
        } else {
            bound_acp
        };
        // Go's `canDACBypass`, read at this request's own snapshot: a caller
        // node access control grants `bypass-dac` reads past document ACP,
        // unless the request's caller denied it the bypass. A delegated read
        // answers for its actor, so the principal's bypass never reaches it.
        let bypassed = match require_bound_nac {
            true => None,
            false => match self
                .with_decided_dac_bypass(txn_ctx.doc_fetcher().as_ref(), request.identity.as_ref())
                .await
            {
                Ok(bypassed) => bypassed,
                Err(error) => return Ok(Turned::Done(QueryResponse::error(error.to_string()))),
            },
        };
        let this = bypassed.as_ref().unwrap_or(self);
        // The walk's decided set, installed on this turn's runner and on the
        // fetcher its reads go through: a document, index, full-text or
        // estimate read of a collection the walk did not decide is refused
        // instead of reaching storage; view cache reads are exempt.
        let guarded;
        let this = match backstop {
            Some(decided) => {
                guarded = this.clone().with_backstop(decided);
                &guarded
            }
            None => this,
        };
        let read_fetcher = this.guard(fetcher.clone());

        let identity = request.identity.clone();
        let mut warnings: Vec<GqlWarning> = Vec::new();

        let scoped_acp =
            match turn_acp(txn_ctx.doc_fetcher().as_ref(), self.acp.clone(), bound_acp).await {
                Ok(provider) => provider,
                Err(error) => return Ok(Turned::Done(QueryResponse::error(error.to_string()))),
            };
        let mut scoped_runner = this.scoped_runner(scoped_acp);
        scoped_runner.collection_provider = txn_provider.clone();
        if prepared.is_some() {
            scoped_runner.retry_inputs = Some(inputs.clone());
        }
        if !txn_ctx.is_readonly() {
            scoped_runner.committed_collection_provider = Some(self.collection_provider.clone());
        }
        if !scoped_runner.acp.supports_transactions() {
            // Even transaction-context implementations without an ACP
            // projection must never fall back to mutating an external
            // provider before the storage transaction commits. The mutator's
            // ordered hook registration will fail closed if it cannot retain
            // hooks.
            scoped_runner.acp_registration_projection = Some(
                txn_ctx
                    .acp_registration_projection()
                    .unwrap_or_else(crate::txn::AcpRegistrationProjection::detached_shared),
            );
        }

        let execution = async {
            match parsed {
                ParsedOperation::Export(plan) if plan.is_mutation() => {
                    if txn_ctx.is_readonly() {
                        return Err(QueryError::execution(
                            "No sets or deletes are allowed in a read-only transaction",
                        ));
                    }
                    let mutator = txn_ctx.doc_mutator().ok_or_else(|| {
                        QueryError::execution("mutations not supported in this transaction context")
                    })?;
                    mutator.set_document_acp(self.acp.clone());
                    let mutator = mutator
                        .with_prepared_inputs(inputs.clone())
                        .unwrap_or(mutator);
                    let mut runner = scoped_runner.for_caller(identity.as_ref());
                    runner.retry_inputs = Some(inputs.clone());
                    runner
                        .execute_export_mutations(
                            &plan,
                            super::export::ExportWrite {
                                fetcher: read_fetcher.clone(),
                                mutator,
                                inputs: inputs.clone(),
                                identity,
                                request_time: request_time
                                    .unwrap_or_else(|| Utc::now().fixed_offset()),
                                request: &request,
                            },
                        )
                        .await
                }
                ParsedOperation::Export(plan) => {
                    scoped_runner.retry_inputs = Some(inputs.clone());
                    scoped_runner
                        .execute_export_query(
                            plan,
                            &request,
                            read_fetcher.clone(),
                            identity,
                            &mut warnings,
                        )
                        .await
                }
                ParsedOperation::Query {
                    mut selects,
                    explain,
                    exhaustive,
                } => {
                    if exhaustive {
                        for select in &mut selects {
                            select.exhaustive = true;
                        }
                    }
                    if let Some(explain_type) = explain {
                        scoped_runner
                            .explain_query_with_fetcher(
                                &request.query,
                                identity,
                                explain_type,
                                variables.as_ref(),
                                &mut warnings,
                                read_fetcher.as_ref(),
                            )
                            .await
                    } else {
                        let result = scoped_runner
                            .execute_selects_internal(
                                &selects,
                                read_fetcher.as_ref(),
                                identity,
                                &mut warnings,
                            )
                            .await?;
                        if !self.in_explicit_txn
                            && txn_ctx.is_readonly()
                            && !require_bound_nac
                            && !require_authority
                        {
                            scoped_runner
                                .remember(
                                    &request,
                                    &selects,
                                    exhaustive,
                                    txn_provider.as_ref(),
                                    read_fetcher.as_ref(),
                                )
                                .await;
                        }
                        Ok(result)
                    }
                }
                ParsedOperation::Mutation {
                    explain, mutations, ..
                } => {
                    if let Some(explain_type) = explain {
                        if explain_type == crate::query_parse::ExplainType::Execute {
                            if txn_ctx.is_readonly() {
                                return Err(QueryError::execution(
                                    "No sets or deletes are allowed in a read-only transaction",
                                ));
                            }
                            let mutator = txn_ctx.doc_mutator().ok_or_else(|| {
                                QueryError::execution(
                                    "mutations not supported in this transaction context",
                                )
                            })?;
                            mutator.set_document_acp(self.acp.clone());
                            scoped_runner
                                .with_collection_provider(txn_provider)
                                .explain_mutation_with_identity_in(
                                    &request.query,
                                    identity,
                                    explain_type,
                                    Some(mutator),
                                    Some(read_fetcher.clone()),
                                )
                                .await
                        } else {
                            this.with_collection_provider(txn_provider)
                                .explain_mutation_with_identity(
                                    &request.query,
                                    identity,
                                    explain_type,
                                )
                                .await
                        }
                    } else {
                        if txn_ctx.is_readonly() {
                            return Err(QueryError::execution(
                                "No sets or deletes are allowed in a read-only transaction",
                            ));
                        }
                        let mutator = txn_ctx.doc_mutator().ok_or_else(|| {
                            QueryError::execution(
                                "mutations not supported in this transaction context",
                            )
                        })?;
                        mutator.set_document_acp(self.acp.clone());
                        let attempt = mutator
                            .with_prepared_inputs(inputs.clone())
                            .unwrap_or_else(|| mutator.clone());
                        scoped_runner
                            .execute_mutations_as_caller(
                                mutations,
                                attempt,
                                identity,
                                Some(read_fetcher.clone()),
                                prepared,
                            )
                            .await
                    }
                }
                ParsedOperation::Subscription { .. } => Err(QueryError::SubscriptionNeedsSse),
                ParsedOperation::Introspection {
                    query,
                    variables,
                    operation_name,
                } => {
                    scoped_runner
                        .execute_introspection(
                            &query,
                            variables.as_ref(),
                            operation_name.as_deref(),
                        )
                        .await
                }
            }
        };

        let result = execution.await;

        Ok(Turned::Done(match result {
            Ok(data) => QueryResponse {
                data: Some(data),
                errors: vec![],
                extensions: None,
            }
            .with_warnings(warnings),
            Err(QueryError::NeedsInput(input)) => {
                return Ok(Turned::NeedsInput(input, txn_ctx.doc_mutator()))
            }
            Err(error) => {
                tracing::debug!(
                    txn_id = txn_ctx.id(),
                    error = %error,
                    "Query execution failed in transaction"
                );
                QueryResponse {
                    data: None,
                    errors: vec![QueryResponseError::from_query_error(error)],
                    extensions: None,
                }
                .with_warnings(warnings)
            }
        }))
    }
}

/// A registry's answer to a run, as the response its caller gets.
pub(super) fn answered(outcome: crate::Result<QueryResponse>) -> QueryResponse {
    match outcome {
        Ok(response) => response,
        Err(QueryError::Transaction(TransactionError::NotFound(missing))) => {
            let error = QueryResponseError::new("transaction not found");
            QueryResponse::error(with_commit_outcome(error, missing.outcome))
        }
        Err(QueryError::Transaction(
            TransactionError::Execution(message) | TransactionError::CommitRefused(message),
        )) => QueryResponse::error(QueryResponseError::from_query_error(QueryError::execution(
            message,
        ))),
        Err(QueryError::Transaction(TransactionError::CommitUncertain(message))) => {
            let error = QueryResponseError::from_query_error(QueryError::execution(message));
            QueryResponse::error(with_commit_outcome(
                error,
                Some(defra_core::CommitOutcome::Indeterminate),
            ))
        }
        Err(QueryError::Transaction(TransactionError::Storage(cause))) => {
            let commit_outcome = cause.commit_outcome();
            let error = QueryResponseError::from_query_error(QueryError::Storage(cause));
            QueryResponse::error(with_commit_outcome(error, commit_outcome))
        }
        Err(error) => QueryResponse::error(error.to_string()),
    }
}

/// The error with the commit outcome it carries, when the class has a wire
/// value. This is where the typed decision made at the engine reaches a
/// GraphQL error (`defra.txn.commit_outcome`).
fn with_commit_outcome(
    error: QueryResponseError,
    outcome: Option<defra_core::CommitOutcome>,
) -> QueryResponseError {
    match outcome.and_then(WriteOutcome::of_commit) {
        Some(outcome) => error.with_outcome(outcome),
        None => error,
    }
}

pub(super) trait DriveCallback<Fut>: Fn(TxnJob<Turned>) -> Fut
where
    Fut: std::future::Future<Output = crate::Result<Turned>>,
{
}

impl<CallbackImplementation, Fut> DriveCallback<Fut> for CallbackImplementation
where
    Fut: std::future::Future<Output = crate::Result<Turned>>,
    CallbackImplementation: Fn(TxnJob<Turned>) -> Fut + ?Sized,
{
}

#[cfg(test)]
mod storage_failure_tests {
    use super::*;

    #[test]
    fn transaction_storage_failure_retains_code_without_authorizing_retry() {
        let error = TransactionError::Storage(storage::Error::from(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "localized storage failure",
        )));
        assert!(!error.is_retryable());
        let response = answered(Err(error.into()));
        assert_eq!(
            response.errors[0].code(),
            Some(crate::executor::STORAGE_FULL_ERROR_CODE)
        );
        assert!(!response.is_transaction_conflict());
    }
}
