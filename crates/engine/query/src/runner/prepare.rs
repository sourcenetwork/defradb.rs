use std::sync::Arc;

use chrono::{FixedOffset, Utc};
use identity::Did;
use rapidhash::{HashMapExt, RapidHashMap};

use crate::error::{QueryError, Result};
use crate::executor::QueryRequest;
use crate::mapper::MutationType;
use crate::prepared::{PreparedMutation, PreparedMutations};
use crate::query_parse::{validate_operation, ParsedOperation};
use crate::txn::TransactionRegistry;

use super::{DocFetcher, QueryRunner};

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    pub(super) async fn prepare_mutations(
        &self,
        request: &QueryRequest,
    ) -> Result<Option<Arc<PreparedMutations>>> {
        self.prepare_mutations_under(request, None).await
    }

    /// `request` prepared again under the DAC bypass an attempt of `stale`
    /// decided in its own transaction, keeping the request time and every
    /// input `stale` already holds, so its creates, signatures and short IDs
    /// stay the ones its attempts used.
    pub(super) async fn prepare_mutations_again(
        &self,
        request: &QueryRequest,
        stale: &PreparedMutations,
        bypassed: bool,
    ) -> Result<Option<Arc<PreparedMutations>>> {
        self.prepare_mutations_under(request, Some((stale, bypassed)))
            .await
    }

    async fn prepare_mutations_under(
        &self,
        request: &QueryRequest,
        again: Option<(&PreparedMutations, bool)>,
    ) -> Result<Option<Arc<PreparedMutations>>> {
        let Some(mutator) = self.mutator.as_ref() else {
            return Ok(None);
        };
        let crdts = mutator.crdts();
        // Only an operation spelled with the `mutation` keyword is a mutation,
        // so a request without it is left to execution to parse, once.
        if request.parsed.is_none() && !request.query.contains("mutation") {
            return Ok(None);
        }
        let variables = super::executor::convert_variables(&request.variables);
        let parsed = self.checked_operation(request, variables.as_ref()).await?;
        if let ParsedOperation::Export(plan) = &parsed {
            if !plan.is_mutation() {
                return Ok(None);
            }
            // The bypass node access control grants the caller now, or the
            // one an attempt decided in its own transaction; each attempt
            // decides it again there. Prepared again, the request keeps its
            // time and the inputs it already resolved.
            let decided = match again {
                Some((_, bypassed)) => self.with_dac_bypass_as_decided(bypassed),
                None => {
                    self.with_decided_dac_bypass(
                        self.read_fetcher().as_ref(),
                        request.identity.as_ref(),
                    )
                    .await?
                }
            };
            let bypassed = decided.as_ref().unwrap_or(self).context().dac_bypass();
            // Its input memo holds prepared authorities that wasm32 does not
            // require to be `Send`; that target runs one thread.
            #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
            let prepared = Arc::new(PreparedMutations {
                request_time: match again {
                    Some((stale, _)) => stale.request_time,
                    None => Utc::now().with_timezone(&FixedOffset::east_opt(0).unwrap()),
                },
                mutations: RapidHashMap::default(),
                inputs: match (again, &request.known_inputs) {
                    (Some((stale, _)), _) => stale.inputs.clone(),
                    (None, Some(known)) => {
                        crate::prepared::PreparedInputMemo::default().with_known(known.clone())
                    }
                    (None, None) => crate::prepared::PreparedInputMemo::default(),
                },
                engine_managed_retry: mutator.engine_retries_batches(),
                parsed: Some(Arc::new(parsed.clone())),
                dac_bypass: crate::prepared::PreparedDacBypass {
                    caller: request.identity.clone(),
                    bypassed,
                },
            });
            return Ok(Some(prepared));
        }
        let ParsedOperation::Mutation {
            mutations, explain, ..
        } = &parsed
        else {
            return Ok(None);
        };
        if mutations.is_empty()
            || !matches!(
                explain,
                None | Some(crate::query_parse::ExplainType::Execute)
            )
        {
            return Ok(None);
        }
        let schema_has_embeddings = if mutator.requires_write_preparation_as(&self.context()) {
            false
        } else {
            let provider = self.effective_provider();
            let mut has_embeddings = false;
            for mutation in mutations {
                if let Some(collection) = provider.get_collection(&mutation.collection_name).await?
                {
                    if !collection.vector_embeddings.is_empty() {
                        has_embeddings = true;
                        break;
                    }
                }
            }
            has_embeddings
        };
        let contains_truncate = mutations
            .iter()
            .any(|mutation| mutation.mutation_type == MutationType::Truncate);
        let request_batch =
            mutations.len() > 1 || self.acp.supports_transactions() || !contains_truncate;
        if !mutator.requires_write_preparation_as(&self.context())
            && !schema_has_embeddings
            && !request_batch
            && self.write_validator.is_none()
        {
            return Ok(None);
        }
        let graphql_text = request.parsed.is_none();
        validate_operation(
            &parsed,
            self.effective_provider().as_ref(),
            graphql_text,
            request.checks_filter_shapes(),
        )
        .await?;
        let decision = super::executor::check_nac(self, &request.identity, &parsed).await;
        if decision.refusal.is_some() {
            return Ok(None);
        }
        // The documents a write targets are chosen through this request's
        // reads, so they go through the walk's backstop as execution's do: an
        // update or delete filter that reaches a collection the walk missed is
        // refused here, and execution reuses the IDs chosen under it.
        let guarded;
        let base = match decision.backstop {
            Some(decided) => {
                guarded = self.clone().with_backstop(decided);
                guarded.read_fetcher()
            }
            None => self.read_fetcher(),
        };
        let identity = request.identity.clone();
        let request_time = match again {
            Some((stale, _)) => stale.request_time,
            None => Utc::now().with_timezone(&FixedOffset::east_opt(0).unwrap()),
        };
        let mut prepared = PreparedMutations {
            request_time,
            mutations: RapidHashMap::new(),
            inputs: match (again, &request.known_inputs) {
                (Some((stale, _)), _) => stale.inputs.clone(),
                (None, Some(known)) => {
                    crate::prepared::PreparedInputMemo::default().with_known(Arc::clone(known))
                }
                (None, None) => crate::prepared::PreparedInputMemo::default(),
            },
            engine_managed_retry: !mutations
                .iter()
                .any(|mutation| mutation.mutation_type == MutationType::Truncate)
                && mutator.engine_retries_batches(),
            parsed: None,
            dac_bypass: crate::prepared::PreparedDacBypass {
                caller: request.identity.clone(),
                bypassed: false,
            },
        };
        if prepared.engine_managed_retry {
            // The identity the mutation's attempts act as.
            let effective_identity = self
                .acting_identity(identity.as_ref())
                .and_then(|value| Did::new(value).ok())
                .unwrap_or_else(Did::wildcard);
            let provider = self.effective_provider();
            let mut targets = rapidhash::RapidHashSet::default();
            for mutation in mutations {
                let permission = match mutation.mutation_type {
                    MutationType::Add | MutationType::Update | MutationType::Upsert => {
                        acp::nac::NodePermission::DocumentUpdate
                    }
                    MutationType::Delete => acp::nac::NodePermission::DocumentDelete,
                    MutationType::Truncate => acp::nac::NodePermission::CollectionTruncate,
                };
                let collection_id = provider
                    .get_collection(&mutation.collection_name)
                    .await?
                    .filter(|col| !col.collection_id.is_empty())
                    .map(|col| col.collection_id.clone());
                targets.insert((collection_id, permission));
            }
            // The core's autocommit decision for the identity the attempts
            // act as (the wildcard when none), recorded for the batch: one
            // request per (collection, operation), its Go order decided in
            // one call and answered with the permission refused, if any.
            let context = self.context().into_owned().with_txn(None).with_identity(
                (!effective_identity.is_wildcard()).then(|| effective_identity.to_string()),
            );
            for (collection_id, permission) in targets {
                let checked = match collection_id.as_deref() {
                    Some(collection_id) => {
                        self.registry
                            .check_collection_access_as(&context, collection_id, permission)
                            .await
                    }
                    None => {
                        self.registry
                            .check_node_access_as(&context, permission)
                            .await
                    }
                };
                let refused = match checked {
                    Ok(()) => None,
                    Err(refusal) => match refusal
                        .to_string()
                        .strip_prefix("not authorized to perform operation. Permission: ")
                    {
                        Some(refused) => Some(refused.to_string()),
                        None => return Err(QueryError::execution(refusal.to_string())),
                    },
                };
                let exact_request = serde_json::to_vec(&(
                    effective_identity.to_string(),
                    collection_id,
                    permission.as_str(),
                ))
                .map_err(|error| QueryError::execution(error.to_string()))?;
                let request = crate::prepared::PreparedInputRequest::new(
                    crate::prepared::PreparedInputKind::NodePermission,
                    exact_request,
                );
                let response = serde_json::to_vec(&refused)
                    .map_err(|error| QueryError::execution(error.to_string()))?;
                prepared.inputs.insert(request, Arc::<[u8]>::from(response));
            }
        }
        // The documents a write may target, chosen under the bypass node
        // access control grants the request's caller now, or under the one
        // an attempt decided in its own transaction. Each attempt decides
        // it again there and ends when it differs, so no attempt works on
        // documents chosen under another bypass.
        let bypassed = match again {
            Some((_, bypassed)) => self.with_dac_bypass_as_decided(bypassed),
            None => {
                self.with_decided_dac_bypass(base.as_ref(), request.identity.as_ref())
                    .await?
            }
        };
        let this = bypassed.as_ref().unwrap_or(self);
        prepared.dac_bypass.bypassed = this.context().dac_bypass();
        let mut documents = Vec::new();
        if contains_truncate && self.write_validator.is_some() {
            if mutations.len() != 1 {
                return Err(QueryError::parse(
                    "truncate mutation must be the only field in an operation",
                ));
            }
            if explain.is_none() {
                let filter = mutations[0].truncate_filter();
                self.authorize_truncate(
                    &mutations[0],
                    &identity,
                    filter.as_ref(),
                    Some(&prepared.inputs),
                    false,
                )
                .await?;
            }
        }
        let mut projected_ids = rapidhash::RapidHashSet::default();
        for mutation in mutations {
            if !matches!(
                mutation.mutation_type,
                MutationType::Add
                    | MutationType::Update
                    | MutationType::Upsert
                    | MutationType::Delete
            ) {
                continue;
            }
            // The documents a mutation decides on carry the function fields
            // its filter names.
            let scoped = base.computing(&crate::function_fields::FunctionFields::of_filter(
                mutation.filter.as_ref(),
            ));
            // A base fetcher the recheck below can borrow for as long as it
            // runs, independent of `documents`, which the loop extends.
            let base_fetcher = scoped.as_deref().unwrap_or(base.as_ref());
            let fetcher = super::prepare_fetcher::PreparationFetcher {
                base: base_fetcher,
                documents: &documents,
            };
            let authorized = this
                .authorize_mutation(
                    mutation,
                    &identity,
                    &fetcher,
                    Some(&projected_ids),
                    Some(&prepared.inputs),
                    false,
                )
                .await?;
            let collection = &authorized.collection;
            // A selection that resolved its target documents decided its
            // function-field conditions; a write naming them by ID did not.
            let decided = authorized.resolved_doc_ids.is_some();
            let mut entry = PreparedMutation {
                doc_ids: authorized
                    .acp_filtered_doc_ids
                    .or(authorized.resolved_doc_ids)
                    .or_else(|| mutation.doc_ids.clone()),
                ..Default::default()
            };
            if mutation.mutation_type == MutationType::Delete {
                let ids = match &entry.doc_ids {
                    Some(ids) => ids.clone(),
                    None => fetcher
                        .get_all(&mutation.collection_name)
                        .await?
                        .iter()
                        .filter_map(|doc| doc.id().map(ToString::to_string))
                        .collect(),
                };
                for id in &ids {
                    documents.push((mutation.collection_name.clone(), id.clone(), None));
                }
                entry.doc_ids = Some(ids);
                prepared.mutations.insert(mutation.output_name(), entry);
                continue;
            }
            // What the request writes is created by its caller, here as when
            // it runs: a block prepared now is the one the run commits.
            let context = self
                .context()
                .into_owned()
                .or_encryption(mutation.encryption())
                .with_creator(identity.as_ref().map(ToString::to_string));
            if mutation.mutation_type == MutationType::Add {
                let docs = self
                    .build_create_inputs(mutation, collection)?
                    .into_iter()
                    .map(|input| {
                        input.to_document_with_schema_and_time(collection, Some(request_time))
                    })
                    .collect::<Result<Vec<_>>>()?;
                // Every chunk of a new document is new, so ask for their
                // vectors now instead of in a wave after a wasted attempt.
                let mut seen = rapidhash::RapidHashSet::default();
                let chunk_requests: Vec<_> = mutator
                    .chunk_embedding_requests(&mutation.collection_name, &docs)
                    .await?
                    .into_iter()
                    // A restore brings its vectors along, so the provider is not asked.
                    .filter(|request| {
                        prepared.inputs.get(request).is_none() && seen.insert(request.clone())
                    })
                    .collect();
                if !chunk_requests.is_empty() {
                    let answers = mutator
                        .resolve_prepared_inputs_as(&context, chunk_requests.clone())
                        .await?;
                    for (request, answer) in chunk_requests.into_iter().zip(answers) {
                        prepared.inputs.insert(request, answer);
                    }
                }
                entry.creates.extend(
                    mutator
                        .prepare_creates_as(&context, &mutation.collection_name, docs)
                        .await?,
                );
            } else {
                let ids = match entry.doc_ids.as_ref() {
                    Some(ids) => ids.clone(),
                    None if mutation.mutation_type == MutationType::Upsert => Vec::new(),
                    None => fetcher
                        .get_all(&mutation.collection_name)
                        .await?
                        .iter()
                        .filter_map(|doc| doc.id().map(ToString::to_string))
                        .collect(),
                };
                entry.doc_ids = Some(ids.clone());
                // A single unconditional ID update can use the same projected
                // read as execution when no persistent write inputs or
                // embeddings need preparation. Keep the ordinary fetch as a
                // fallback and retain its found-target and prepare_write
                // behavior below.
                let projected_fields = if mutation.mutation_type == MutationType::Update
                    && mutations.len() == 1
                    && mutation.doc_ids.is_some()
                    && mutation.filter.is_none()
                    && mutation.encrypt_fields.is_empty()
                    && !mutation.encrypt_doc
                    && !mutator.requires_write_preparation_as(&self.context())
                    && collection.vector_embeddings.is_empty()
                    && mutator.supports_projected_updates()
                {
                    let patch_fields = mutation.update_fields(collection)?;
                    crate::update_parts::planned(&crdts, collection, &patch_fields, None)
                } else {
                    None
                };
                let mut docs = if let Some(fields) = projected_fields {
                    match fetcher
                        .get_by_ids_projected(&mutation.collection_name, &ids, &fields)
                        .await?
                    {
                        Some(result) => result,
                        None => fetcher.get_by_ids(&mutation.collection_name, &ids).await?,
                    }
                } else {
                    fetcher.get_by_ids(&mutation.collection_name, &ids).await?
                }
                .into_docs();
                if mutation.mutation_type == MutationType::Upsert && docs.is_empty() {
                    if let Some(input) = mutation.create_input.first() {
                        let input = self.build_upsert_input_from_map(collection, input)?;
                        let doc = input
                            .to_create_input()
                            .to_document_with_schema_and_time(collection, Some(request_time))?;
                        entry.creates.push(
                            mutator
                                .prepare_write_as(&context, &mutation.collection_name, doc, None)
                                .await?,
                        );
                    }
                } else {
                    for doc in &mut docs {
                        if mutation.mutation_type == MutationType::Update {
                            // A relation filter already chose these IDs
                            // through the planner; a stored document cannot
                            // answer it again. A filter that chose them also
                            // decided its conditions on a function field, so
                            // only the stored ones are checked again; a write
                            // naming its documents by ID decided nothing, and
                            // its whole predicate is checked here.
                            if let Some(filter) = mutation
                                .filter
                                .as_ref()
                                .filter(|filter| !filter.has_relation_filters())
                                .and_then(|filter| {
                                    crate::runner::plan::recheck_filter(filter, collection, decided)
                                })
                            {
                                // A predicate that reads a function field is
                                // decided on the document the transform
                                // computes from, which the scan that reads it
                                // does too: matching the stored document would
                                // see no value and drop a target execution
                                // still updates.
                                let matched = if crate::runner::plan::reads_function_field(
                                    &filter, collection,
                                ) {
                                    let computed =
                                        crate::plan::mutation::response_fields::computed_document(
                                            base_fetcher,
                                            &crate::function_fields::FunctionFields::of_filter(
                                                Some(&filter),
                                            ),
                                            &mutation.collection_name,
                                            doc.clone(),
                                        )
                                        .await?;
                                    crate::document::matches_document_filter(
                                        &computed, collection, &filter,
                                    )?
                                } else {
                                    crate::document::matches_document_filter(
                                        doc, collection, &filter,
                                    )?
                                };
                                if !matched {
                                    continue;
                                }
                            }
                        }
                        if let Some(id) = doc.id().map(ToString::to_string) {
                            entry.update_targets.insert(id);
                        }
                        let modified: rapidhash::RapidHashSet<String> = if mutation.mutation_type
                            == MutationType::Update
                        {
                            let input = self.build_update_input(mutation, collection)?;
                            input.apply_to_with_time(
                                &crdts,
                                doc,
                                Some(collection),
                                Some(request_time),
                            )?;
                            input.field_names()
                        } else {
                            let input = self
                                .build_upsert_input_from_map(collection, &mutation.update_input)?;
                            input.apply_to(&crdts, doc, Some(collection), request_time)?;
                            input.fields.keys().cloned().collect()
                        };
                        let doc = mutator
                            .prepare_write_as(
                                &context,
                                &mutation.collection_name,
                                doc.clone(),
                                Some(modified.clone()),
                            )
                            .await?;
                        if let (Some(id), Some(write)) = (doc.id(), doc.write_preparation()) {
                            entry.updates.insert(id.to_string(), Arc::clone(write));
                        }
                        if let Some(id) = doc.id().map(ToString::to_string) {
                            let mut embeddings = Vec::new();
                            for embedding in &collection.vector_embeddings {
                                if modified.contains(&embedding.field_name)
                                    || !embedding
                                        .fields
                                        .iter()
                                        .any(|source| modified.contains(source))
                                {
                                    continue;
                                }
                                let Some(value) = doc.get(&embedding.field_name).cloned() else {
                                    continue;
                                };
                                let Some(request) = mutator
                                    .prepared_embedding_request(
                                        &mutation.collection_name,
                                        &embedding.field_name,
                                        &doc,
                                    )
                                    .await?
                                else {
                                    continue;
                                };
                                let dependencies = embedding
                                    .fields
                                    .iter()
                                    .filter_map(|field| {
                                        doc.get(field).cloned().map(|value| (field.clone(), value))
                                    })
                                    .collect();
                                embeddings.push(crate::prepared::PreparedEmbedding {
                                    field: embedding.field_name.clone(),
                                    value,
                                    dependencies,
                                    request,
                                });
                            }
                            if !embeddings.is_empty() {
                                entry.embeddings.insert(id.clone(), embeddings);
                            }
                            documents.push((mutation.collection_name.clone(), id, Some(doc)));
                        }
                    }
                }
            }
            for created in &entry.creates {
                if let Some(write) = created.write_preparation() {
                    let mut projected = created.clone();
                    let id = crate::prepared::prepared_doc_id(write);
                    projected_ids.insert(id.to_string());
                    projected.set_id(id);
                    documents.push((
                        mutation.collection_name.clone(),
                        projected.id().unwrap().to_string(),
                        Some(projected),
                    ));
                }
            }
            prepared.mutations.insert(mutation.output_name(), entry);
        }
        prepared.parsed = Some(Arc::new(parsed));
        // Its input memo holds prepared authorities that wasm32 does not
        // require to be `Send`; that target runs one thread.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let prepared = Arc::new(prepared);
        Ok(Some(prepared))
    }
}
