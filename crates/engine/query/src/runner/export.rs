use std::sync::Arc;

use chrono::{DateTime, FixedOffset};
use identity::Did;
use rapidhash::RapidHashMap;
use serde_json::{Map, Value};

use crate::error::{QueryError, Result};
use crate::executor::{FilterOrigin, GqlWarning, QueryExecutor, QueryRequest};
use crate::mutator::{DocMutator, MutationBatchOperation};
use crate::prepared::{PreparedInputMemo, PreparedMutations};
use crate::query_parse::export::ExportOperation;
use crate::query_parse::{validate_operation, ParsedOperation};

use super::{DocFetcher, QueryRunner};

type Variables = RapidHashMap<String, Value>;

pub(super) struct ExportWrite<'request> {
    pub fetcher: Arc<dyn DocFetcher>,
    pub mutator: Arc<dyn DocMutator>,
    pub inputs: PreparedInputMemo,
    pub identity: Option<Did>,
    pub request_time: DateTime<FixedOffset>,
    pub request: &'request QueryRequest,
}

impl QueryRunner {
    pub(super) async fn execute_export_query(
        &self,
        plan: Arc<ExportOperation>,
        request: &QueryRequest,
        fetcher: Arc<dyn DocFetcher>,
        identity: Option<Did>,
        warnings: &mut Vec<GqlWarning>,
        refusals: &mut Vec<QueryError>,
    ) -> Result<Value> {
        let mut variables = plan.variables(super::executor::convert_variables(&request.variables));
        let mut result = Map::new();
        // The caller the steps are authorized as: the one the request names,
        // or the one its context names when it names none.
        let nac_actor = super::turn::request_actor(request);
        for step in &plan.steps {
            let parsed = plan.parse_step(step, &variables, self.query_limits)?;
            validate_operation(
                &parsed,
                self.effective_provider().as_ref(),
                true,
                request.filter_origin == FilterOrigin::Request,
            )
            .await?;
            let require_authority = request.context.transactional_authority_required();
            let mut step_backstop = None;
            if require_authority || fetcher.nac_enabled() {
                let step_checks = super::nac_scope::checks_for_operation(
                    &parsed,
                    self.effective_provider().as_ref(),
                )
                .await?;
                if let Some(refusal) = self
                    .refused_by_node_access(
                        fetcher.as_ref(),
                        &nac_actor,
                        step_checks.checks(),
                        require_authority,
                        false,
                    )
                    .await
                {
                    let message = refusal
                        .errors
                        .into_iter()
                        .next()
                        .map(|error| error.message)
                        .unwrap_or_else(|| "not authorized to perform operation".to_owned());
                    return Err(QueryError::permission_denied(message));
                }
                // The step's own decided set guards the reads it makes: the
                // request-level walk decides only its unconditional roots, so
                // a set installed from it would refuse an owner's own related
                // collection, or a conditional root. The step's walk saw both.
                // The node-wide probe runs only when the step left a set to
                // enforce.
                if !require_authority {
                    step_backstop = self.installable_backstop(&step_checks);
                    if step_backstop.is_some()
                        && self
                            .holds_node_wide_get_collection(fetcher.as_ref(), &nac_actor, false)
                            .await
                    {
                        step_backstop = None;
                    }
                }
            }
            let step_runner = match step_backstop {
                Some(decided) => self.clone().with_backstop(decided),
                None => self.clone(),
            };
            let step_fetcher = step_runner.guard(Arc::clone(&fetcher));
            let ParsedOperation::Query {
                mut selects,
                exhaustive,
                ..
            } = parsed
            else {
                return Err(QueryError::parse(
                    "@export requires a query or mutation field in a data operation",
                ));
            };
            if exhaustive {
                for select in &mut selects {
                    select.exhaustive = true;
                }
            }
            let data = step_runner
                .execute_selects_internal(
                    &selects,
                    step_fetcher.as_ref(),
                    identity.clone(),
                    warnings,
                    refusals,
                )
                .await?;
            step.capture(&data, &mut variables)?;
            result.extend(take_fields(data)?);
        }
        Ok(Value::Object(result))
    }

    pub(super) async fn execute_export_mutations(
        &self,
        plan: &ExportOperation,
        write: ExportWrite<'_>,
    ) -> Result<Value> {
        let mut variables =
            plan.variables(super::executor::convert_variables(&write.request.variables));
        let mut result = Map::new();
        let mut created_ids = RapidHashMap::default();
        let provider = self.effective_provider();
        // The caller each step is authorized as, with the same precedence as
        // preparation: the request's identity, then its context's.
        let nac_actor = super::turn::request_actor(write.request);
        for step in &plan.steps {
            let parsed = plan.parse_step(step, &variables, self.query_limits)?;
            validate_operation(
                &parsed,
                provider.as_ref(),
                true,
                write.request.filter_origin == FilterOrigin::Request,
            )
            .await?;
            let require_authority = write.request.context.transactional_authority_required();
            let mut step_backstop = None;
            if require_authority || write.fetcher.nac_enabled() {
                let step_checks =
                    super::nac_scope::checks_for_operation(&parsed, provider.as_ref()).await?;
                if let Some(refusal) = self
                    .refused_by_node_access(
                        write.fetcher.as_ref(),
                        &nac_actor,
                        step_checks.checks(),
                        require_authority,
                        false,
                    )
                    .await
                {
                    let message = refusal
                        .errors
                        .into_iter()
                        .next()
                        .map(|error| error.message)
                        .unwrap_or_else(|| "not authorized to perform operation".to_owned());
                    return Err(QueryError::permission_denied(message));
                }
                // The step's own decided set guards the reads it makes; the
                // request-level walk decides only its unconditional roots.
                // The node-wide probe runs only when the step left a set to
                // enforce.
                if !require_authority {
                    step_backstop = self.installable_backstop(&step_checks);
                    if step_backstop.is_some()
                        && self
                            .holds_node_wide_get_collection(
                                write.fetcher.as_ref(),
                                &nac_actor,
                                false,
                            )
                            .await
                    {
                        step_backstop = None;
                    }
                }
            }
            let step_runner = match step_backstop {
                Some(decided) => self.clone().with_backstop(decided),
                None => self.clone(),
            };
            let step_fetcher = step_runner.guard(write.fetcher.clone());
            let ParsedOperation::Mutation { mutations, .. } = parsed else {
                return Err(QueryError::parse(
                    "@export requires a query or mutation field in a data operation",
                ));
            };
            let mutations = step_runner.settled_mutations(mutations).await?;
            let mut data = Map::new();
            for mutation in &mutations {
                let value = Box::pin(step_runner.execute_single_mutation(
                    mutation,
                    write.mutator.clone(),
                    write.identity.clone(),
                    write.request_time,
                    Some(step_fetcher.clone()),
                    None,
                    Some(write.inputs.clone()),
                    &mut created_ids,
                    true,
                ))
                .await?;
                data.insert(mutation.output_name(), value);
            }
            let data = Value::Object(data);
            step.capture(&data, &mut variables)?;
            result.extend(take_fields(data)?);
        }
        Ok(Value::Object(result))
    }

    pub(super) async fn execute_export_batch(
        &self,
        plan: Arc<ExportOperation>,
        request: QueryRequest,
        identity: Option<Did>,
        prepared: &PreparedMutations,
    ) -> Result<Value> {
        let mutator = self.mutator.as_ref().ok_or_else(|| {
            QueryError::execution("mutations require a mutator; call with_mutator() first")
        })?;
        let inputs = prepared.inputs.clone();
        let mutator = mutator
            .with_prepared_inputs(inputs.clone())
            .unwrap_or_else(|| mutator.clone());
        let batch = mutator.begin_batch().await?.ok_or_else(|| {
            QueryError::execution("@export mutations require a transaction-capable mutator")
        })?;
        let selected = match self.context().collection_version() {
            Some(version_id) => Some(
                self.collection_provider
                    .get_collection_by_version_id(version_id)
                    .await?
                    .ok_or_else(|| {
                        QueryError::execution(format!(
                            "collection version '{version_id}' not found"
                        ))
                    })?,
            ),
            None => None,
        };
        let request_time = prepared.request_time;
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let runner = Arc::new(self.scoped_runner(self.acp.clone()));
        let request = Arc::new(request);
        // Its input memo holds prepared authorities that wasm32 does not
        // require to be `Send`; that target runs one thread.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let prepared = Arc::new(prepared.clone());
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let operation: MutationBatchOperation = Arc::new(move |mutator, fetcher| {
            let (runner, request, plan) = (runner.clone(), request.clone(), plan.clone());
            let (selected, identity, inputs) = (selected.clone(), identity.clone(), inputs.clone());
            let prepared = prepared.clone();
            Box::pin(async move {
                if let Some(version) = selected {
                    mutator.pin_collection((*version).clone())?;
                }
                mutator.set_document_acp(runner.acp.clone());
                // This batch's reads, behind the walk's backstop.
                let fetcher = runner.guard(fetcher);
                let acp = fetcher.scoped_acp(runner.acp.clone()).await?;
                // The DAC bypass the request was prepared under, decided again
                // in this attempt's transaction, as plain mutations do.
                let mut runner = runner
                    .scoped_runner(acp)
                    .with_attempt_dac_bypass(fetcher.as_ref(), Some(&prepared))
                    .await?;
                runner.acp_registration_projection = mutator.acp_registration_projection();
                runner.retry_inputs = Some(inputs.clone());
                runner
                    .execute_export_mutations(
                        &plan,
                        ExportWrite {
                            fetcher,
                            mutator,
                            inputs,
                            identity,
                            request_time,
                            request: &request,
                        },
                    )
                    .await
            })
        });
        batch.run(operation).await
    }

    pub(super) async fn execute_export_text(
        &self,
        plan: Arc<ExportOperation>,
        text: &str,
        identity: Option<Did>,
        variables: Option<&Variables>,
    ) -> Result<Value> {
        let mut request = QueryRequest::new(text).with_context(self.context().into_owned());
        request.identity = identity;
        request.variables = variables
            .map(|vars| Value::Object(vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect()));
        request.parsed = Some(Arc::new(ParsedOperation::Export(plan)));
        let response = QueryExecutor::execute(self, request).await;
        if let Some(error) = response.errors.into_iter().next() {
            // An invalid request stays one, as on the direct path.
            return Err(if error.is_invalid_request() {
                QueryError::InvalidArgument(error.message)
            } else {
                QueryError::execution(error.message)
            });
        }
        response
            .data
            .ok_or_else(|| QueryError::execution("@export returned no data"))
    }
}

fn take_fields(data: Value) -> Result<Map<String, Value>> {
    match data {
        Value::Object(fields) => Ok(fields),
        _ => Err(QueryError::execution(
            "@export root result is not an object",
        )),
    }
}
