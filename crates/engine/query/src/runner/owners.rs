
use defra_core::RequestContext;
use identity::Did;
use rapidhash::RapidHashSet;

use super::turn::{Start, Turned};
use super::{DocFetcher, QueryRunner};
use crate::error::{QueryError, Result};
use crate::executor::QueryRequest;
use crate::owners::{
    DocumentAccessDecision, DocumentAccessMode, DocumentOwnerObservation, MAX_OWNER_OBSERVATIONS,
};
use crate::prepared::PreparedInputMemo;
use crate::txn::{txn_job, TransactionHandle, TransactionRegistry};

pub(super) async fn named_access_decision(
    acp: &dyn acp::DocumentACP,
    actor: &Did,
    permission: &str,
    policy: &schema::PolicyDescription,
    doc_id: &str,
    node: Option<bool>,
) -> Result<DocumentAccessDecision> {
    let Some(node_allowed) = node else {
        return Ok(DocumentAccessDecision::Unknown);
    };
    match acp
        .check_named_permission(actor, permission, &policy.id, &policy.resource_name, doc_id)
        .await
    {
        Ok(named_allowed) if node_allowed && named_allowed => Ok(DocumentAccessDecision::Visible),
        Ok(_) => Ok(DocumentAccessDecision::Denied),
        Err(acp::Error::UnsupportedNamedPermission) => Ok(DocumentAccessDecision::Unknown),
        Err(error) => Err(QueryError::execution(error.to_string())),
    }
}

fn validate_observation_ids(collection: &str, doc_ids: &[String]) -> Result<()> {
    let mut name = collection.chars();
    if !name
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !name.all(|c| c.is_ascii_alphanumeric() || c == '_')
        || collection.len() > 1024
        || doc_ids.is_empty()
        || doc_ids.len() > MAX_OWNER_OBSERVATIONS
        || doc_ids.iter().any(|id| id.is_empty() || id.len() > 1024)
    {
        return Err(QueryError::parse(format!(
            "choose a collection and between 1 and {MAX_OWNER_OBSERVATIONS} known document IDs"
        )));
    }
    Ok(())
}

impl<F, R> QueryRunner<F, R>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    pub(super) async fn observe_access(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        actor: Did,
        mode: DocumentAccessMode,
    ) -> Result<Vec<DocumentAccessDecision>> {
        if actor.is_wildcard() {
            return Err(QueryError::execution("an explicit actor DID is required"));
        }
        if let DocumentAccessMode::DelegatedRead = mode {
            return Ok(self
                .observe_owners(context, handle, collection, doc_ids, Some(actor), true)
                .await?
                .into_iter()
                .map(|row| {
                    if row.visible {
                        DocumentAccessDecision::Visible
                    } else {
                        DocumentAccessDecision::Unknown
                    }
                })
                .collect());
        }
        let (named, document, node_permission, authoritative) = match mode {
            DocumentAccessMode::Named {
                permission,
                node_permission,
            } => (Some(permission), None, node_permission, false),
            DocumentAccessMode::Document {
                permission,
                node_permission,
            } => (None, Some(permission), node_permission, false),
            DocumentAccessMode::AuthoritativeDocument {
                permission,
                node_permission,
            } => (None, Some(permission), node_permission, true),
            DocumentAccessMode::DelegatedRead => unreachable!(),
        };
        validate_observation_ids(collection, doc_ids)?;
        let context = context.with_dac_bypass(false);
        let collection = collection.to_owned();
        let doc_ids = doc_ids.to_vec();
        let acp = self.acp.clone();
        let job = txn_job(move |turn| {
            Box::pin(async move {
                let ctx = turn
                    .context()
                    .map_err(|error| QueryError::execution(error.to_string()))?;
                let acp = if acp.supports_transactions() {
                    match ctx.doc_fetcher().transaction_acp(acp).await? {
                        Some(acp) => acp,
                        None => return Ok(vec![DocumentAccessDecision::Unknown; doc_ids.len()]),
                    }
                } else {
                    acp
                };
                let provider = ctx.collection_provider().ok_or_else(|| {
                    QueryError::execution("transaction schema observation is unavailable")
                })?;
                let definition = provider
                    .get_collection(&collection)
                    .await?
                    .ok_or_else(|| QueryError::collection_not_found(&collection))?;
                let policy = definition.policy.as_ref().ok_or_else(|| {
                    QueryError::execution("collection has no document authorization policy")
                })?;
                let node = ctx
                    .doc_fetcher()
                    .check_bound_collection_permissions(
                        &definition.collection_id,
                        &actor,
                        &[node_permission],
                        true,
                    )
                    .await?
                    .map(acp::nac::NodeDecision::is_granted);
                let fetcher = ctx.doc_fetcher();
                let Some(node_allowed) = node else {
                    return Ok(vec![DocumentAccessDecision::Unknown; doc_ids.len()]);
                };
                let rows = fetcher.get_by_ids(&collection, &doc_ids).await?;
                let missing: RapidHashSet<&str> =
                    rows.missing_ids().iter().map(String::as_str).collect();
                let mut result = Vec::with_capacity(doc_ids.len());
                for doc_id in &doc_ids {
                    if missing.contains(doc_id.as_str()) {
                        result.push(if authoritative {
                            DocumentAccessDecision::NotFound
                        } else {
                            DocumentAccessDecision::Unknown
                        });
                        continue;
                    }
                    let decision = match (&named, document) {
                        (Some(permission), _) => {
                            named_access_decision(
                                acp.as_ref(),
                                &actor,
                                permission,
                                policy,
                                doc_id,
                                node,
                            )
                            .await?
                        }
                        (_, Some(permission)) => {
                            let allowed = acp
                                .check_doc_access(
                                    &acp::Identity::Authenticated(actor.clone()),
                                    permission,
                                    &policy.id,
                                    &policy.resource_name,
                                    doc_id,
                                )
                                .await
                                .map_err(|error| QueryError::execution(error.to_string()))?;
                            if node_allowed && allowed {
                                DocumentAccessDecision::Visible
                            } else {
                                DocumentAccessDecision::Denied
                            }
                        }
                        _ => unreachable!(),
                    };
                    result.push(decision);
                }
                let discloses_existence = |decision: &DocumentAccessDecision| {
                    matches!(
                        decision,
                        DocumentAccessDecision::Denied | DocumentAccessDecision::NotFound
                    )
                };
                if result.iter().any(discloses_existence)
                    && fetcher
                        .check_bound_node_permissions(
                            &actor,
                            &[acp::nac::NodePermission::DacBypass],
                            true,
                        )
                        .await?
                        != Some(acp::nac::NodeDecision::Granted)
                {
                    for decision in result
                        .iter_mut()
                        .filter(|decision| discloses_existence(decision))
                    {
                        *decision = DocumentAccessDecision::Unknown;
                    }
                }
                Ok(result)
            })
        });
        self.registry
            .run_as(&context, handle, self.deadline(), job)
            .await
            .map_err(|error| QueryError::execution(error.to_string()))?
    }

    pub(super) async fn observe_owners(
        &self,
        context: RequestContext,
        handle: &TransactionHandle,
        collection: &str,
        doc_ids: &[String],
        identity: Option<identity::Did>,
        node_authorized: bool,
    ) -> Result<Vec<DocumentOwnerObservation>> {
        validate_observation_ids(collection, doc_ids)?;
        let context = if node_authorized {
            context.with_dac_bypass(false)
        } else {
            context.or_ambient()
        };
        let nac_identity =
            if node_authorized {
                Some(
                    Did::new(context.identity().ok_or_else(|| {
                        QueryError::execution("transaction principal is required")
                    })?)
                    .map_err(|error| QueryError::execution(error.to_string()))?,
                )
            } else {
                None
            };
        let identity = match identity {
            Some(identity) => Some(identity),
            None => context
                .identity()
                .map(Did::new)
                .transpose()
                .map_err(|error| QueryError::execution(error.to_string()))?,
        };
        let ids = serde_json::to_string(doc_ids)
            .map_err(|error| QueryError::execution(error.to_string()))?;
        let request = QueryRequest::new(format!("{{ {collection}(docID: {ids}) {{ _docID }} }}"))
            .with_identity(identity)
            .with_context(context.clone());
        let runner = if node_authorized {
            self.for_request(context.clone())
        } else {
            self.for_query(&request)
        };
        // The inputs every attempt of this observation shares: a provider
        // answer an attempt misses is fetched here, outside the transaction,
        // and the observation runs again with it.
        let inputs = PreparedInputMemo::default();
        loop {
            let job = owner_job(
                runner.clone(),
                request.clone(),
                collection.to_owned(),
                doc_ids.to_vec(),
                nac_identity.clone(),
                context.clone(),
                inputs.clone(),
            );
            match self
                .registry
                .run_as(&context, handle, self.deadline(), job)
                .await
                .map_err(|error| QueryError::execution(error.to_string()))?
            {
                Err(QueryError::NeedsInput(input)) => {
                    inputs
                        .answer_wave(&input, |wave| runner.resolve_wave(&inputs, wave))
                        .await?
                }
                answered => return answered,
            }
        }
    }
}

const UNBOUND_OWNER: &str = "transaction-bound authorization is unavailable for owner observations";

/// One attempt of an owner observation, run where the transaction lives. A
/// provider answer it lacks ends it with [`QueryError::NeedsInput`].
fn owner_job<F, R>(
    runner: QueryRunner<F, R>,
    request: QueryRequest,
    collection: String,
    doc_ids: Vec<String>,
    nac_identity: Option<Did>,
    authorization: RequestContext,
    inputs: PreparedInputMemo,
) -> crate::txn::TxnJob<Result<Vec<DocumentOwnerObservation>>>
where
    F: DocFetcher + 'static,
    R: TransactionRegistry,
{
    let node_authorized = nac_identity.is_some();
    txn_job(move |turn| {
        Box::pin(async move {
            if !authorization.authorization_valid_now() {
                return Err(QueryError::permission_denied(
                    "request authorization expired before the transaction turn",
                ));
            }
            let ctx = turn
                .context()
                .map_err(|error| QueryError::execution(error.to_string()))?;
            let acp = ctx
                .doc_fetcher()
                .transaction_acp(runner.acp.clone())
                .await?
                .ok_or_else(|| QueryError::execution(UNBOUND_OWNER))?;
            let provider = ctx.collection_provider().ok_or_else(|| {
                QueryError::execution("transaction schema observation is unavailable")
            })?;
            let definition = provider
                .get_collection(&collection)
                .await?
                .ok_or_else(|| QueryError::collection_not_found(&collection))?;
            drop(ctx);
            // The ordinary read path owns node, application, document and live
            // membership gates. Both reads stay on this one transaction turn.
            let delegation = nac_identity.map(|identity| super::turn::DelegatedAuthority {
                identity,
                acp: acp.clone(),
            });
            let response = match runner
                .run_turn_with_delegation(
                    turn,
                    request,
                    inputs.clone(),
                    Start::Text,
                    delegation,
                    None,
                )
                .await
            {
                Turned::Done(response) => response,
                Turned::NeedsInput(input, _) => return Err(QueryError::NeedsInput(input)),
            };
            if let Some(error) = response.errors.first() {
                return Err(QueryError::execution(error.message.clone()));
            }
            let rows = response
                .data
                .as_ref()
                .and_then(|data| data.get(&collection))
                .and_then(|rows| rows.as_array());
            // Node denial uses an empty data object on the normal read path.
            if node_authorized && rows.is_none() {
                return Err(QueryError::execution(
                    "transaction principal is not authorized for document reads",
                ));
            }
            let visible: RapidHashSet<&str> = rows
                .into_iter()
                .flatten()
                .filter_map(|row| row.get("_docID").and_then(|id| id.as_str()))
                .collect();
            let mut result = Vec::with_capacity(doc_ids.len());
            for doc_id in doc_ids {
                let readable = visible.contains(doc_id.as_str());
                let owner = match &definition.policy {
                    _ if !readable || node_authorized => None,
                    Some(policy) => {
                        let acp_error =
                            |error: acp::Error| QueryError::execution(error.to_string());
                        if acp
                            .is_doc_registered(&policy.id, &policy.resource_name, &doc_id)
                            .await
                            .map_err(acp_error)?
                        {
                            acp.get_doc_owner(&policy.id, &policy.resource_name, &doc_id)
                                .await
                                .map_err(acp_error)?
                        } else {
                            None
                        }
                    }
                    None => None,
                };
                result.push(DocumentOwnerObservation {
                    doc_id,
                    visible: readable,
                    owner,
                });
            }
            Ok(result)
        })
    })
}
