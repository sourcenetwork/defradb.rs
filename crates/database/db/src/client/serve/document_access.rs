use defra_core::RequestContext;
use query::error::{AnswerKind, ErrorAnswer};
use query::executor::QueryExecutor;

use super::{answer, query_answer, Served};
use crate::client::wire::{
    DocDecisionAnswer, DocDecisionBody, DocRelationshipAddedAnswer, DocRelationshipBody,
    DocRelationshipDeletedAnswer, OwnDocumentAnswer, OwnDocumentsAnswer, OwnDocumentsBody,
    PolicyAnswer, PolicyIdAnswer,
};
use crate::{Client, DocRelationship};

/// What a node that runs without document access control answers, with status
/// 503, to an operation on document relationships.
pub const DOCUMENT_ACP_OFF: &str = "Document ACP operations are not enabled. \
     Start the server with ACP enabled to use this feature.";

/// What an operation that only runs in a transaction answers without one.
pub(super) const TRANSACTION_REQUIRED: &str = "x-defradb-tx is required";

fn bad_request(message: impl Into<String>) -> ErrorAnswer {
    ErrorAnswer::new(AnswerKind::BadRequest, message)
}

/// The client, on a node that runs document access control.
fn served(client: &dyn Client) -> Served<&dyn Client> {
    match client.serves_document_acp() {
        true => Ok(client),
        false => Err(ErrorAnswer::new(
            AnswerKind::ServiceUnavailable,
            DOCUMENT_ACP_OFF,
        )),
    }
}

/// The client that changes relationships in `context`: in the transaction it
/// names, only on a node whose document access control joins it or stages the
/// changes owed to it there.
fn changing<'client>(
    client: &'client dyn Client,
    context: &RequestContext,
) -> Served<&'client dyn Client> {
    let client = served(client)?;
    match context.txn().is_some() && !client.relationships_in_transactions() {
        true => Err(ErrorAnswer::new(
            AnswerKind::NotImplemented,
            "transaction-bound document relationships are unavailable",
        )),
        false => Ok(client),
    }
}

fn identified(context: &RequestContext) -> Served<()> {
    match context.identity() {
        Some(_) => Ok(()),
        None => Err(ErrorAnswer::new(
            AnswerKind::Unauthorized,
            "identity required for document ACP",
        )),
    }
}

fn relationship(body: &DocRelationshipBody) -> DocRelationship<'_> {
    DocRelationship {
        collection: &body.collection,
        doc_id: &body.doc_id,
        relation: &body.relation,
        target: &body.target_actor,
    }
}

/// Adds a policy, its text as Go sends it. A remote provider derives the ID
/// from `nonce`, 64 hexadecimal characters: sent again with the same one, the
/// request returns the same policy and makes no second one.
pub async fn add_policy(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    policy: &str,
    nonce: Option<&str>,
) -> Served<PolicyIdAnswer> {
    let nonce = nonce
        .map(str::parse::<acp::PolicyNonce>)
        .transpose()
        .map_err(|error| bad_request(error.to_string()))?;
    executor
        .add_dac_policy_as(context, policy, nonce)
        .await
        .map(|policy_id| PolicyIdAnswer { policy_id })
        .map_err(query_answer)
}

/// Every policy the node holds.
pub async fn list_policies(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<Vec<PolicyAnswer>> {
    let policies = executor
        .list_dac_policies_as(context)
        .await
        .map_err(query_answer)?;
    Ok(policies.iter().map(PolicyAnswer::from).collect())
}

pub async fn get_policy(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    id: &str,
) -> Served<PolicyAnswer> {
    executor
        .get_dac_policy_as(context, id)
        .await
        .map_err(query_answer)?
        .as_ref()
        .map(PolicyAnswer::from)
        .ok_or_else(|| ErrorAnswer::new(AnswerKind::NotFound, format!("Policy '{id}' not found")))
}

/// The light client status of the remote document access provider.
pub async fn document_acp_status(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<acp::LightClientStatus> {
    executor
        .acp_light_client_status_as(context)
        .await
        .map_err(query_answer)
}

/// Whether an actor holds a permission on a document; it changes nothing.
pub async fn decide_doc_access(
    client: &dyn Client,
    context: &RequestContext,
    body: &DocDecisionBody,
) -> Served<DocDecisionAnswer> {
    let required = [
        &body.actor,
        &body.permission,
        &body.policy_id,
        &body.resource_name,
        &body.doc_id,
    ];
    if required.iter().any(|value| value.is_empty()) {
        return Err(bad_request(
            "missing a required argument needed to decide doc access.",
        ));
    }
    let actor = body
        .actor
        .parse::<identity::Did>()
        .map_err(|error| bad_request(format!("invalid actor DID: {error}")))?;
    let permission = match body.permission.as_str() {
        "read" => acp::DocumentPermission::Read,
        "update" => acp::DocumentPermission::Update,
        "delete" => acp::DocumentPermission::Delete,
        other => {
            return Err(bad_request(format!(
                "invalid document permission '{other}'"
            )))
        }
    };
    served(client)?
        .check_doc_access(
            context,
            &actor,
            permission,
            &body.policy_id,
            &body.resource_name,
            &body.doc_id,
        )
        .await
        .map(|allowed| DocDecisionAnswer { allowed })
        .map_err(answer)
}

/// Which of the documents the caller names it owns, read in the transaction
/// it names, under the read access of its queries there.
pub async fn own_documents(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    body: &OwnDocumentsBody,
) -> Served<OwnDocumentsAnswer> {
    let unauthorized = |message| ErrorAnswer::new(AnswerKind::Unauthorized, message);
    let actor = context
        .identity()
        .map(|did| identity::Did::new_unchecked(did.to_owned()))
        .ok_or_else(|| unauthorized("authentication required"))?;
    let txn = context
        .txn()
        .ok_or_else(|| bad_request(TRANSACTION_REQUIRED))?;
    if !context.authorization_valid_now() {
        return Err(unauthorized("request authorization expired"));
    }
    let handle = query::TransactionHandle::new(txn.to_string());
    let rows = executor
        .observe_document_owners_in_txn(
            context.clone().with_dac_bypass(false),
            &handle,
            &body.collection,
            &body.doc_ids,
            Some(actor.clone()),
        )
        .await
        .map_err(|error| bad_request(error.to_string()))?;
    let documents = rows
        .into_iter()
        .map(|row| OwnDocumentAnswer {
            doc_id: row.doc_id,
            visible: row.visible,
            is_owner: row.visible && row.owner.as_ref() == Some(&actor),
            owner_registered: row.visible && row.owner.is_some(),
        })
        .collect();
    Ok(OwnDocumentsAnswer { documents })
}

/// Go's `AddDACActorRelationship`.
pub async fn add_doc_relationship(
    client: &dyn Client,
    context: &RequestContext,
    body: &DocRelationshipBody,
) -> Served<DocRelationshipAddedAnswer> {
    let change = changing(client, context)?
        .change_doc_relationship(context, relationship(body), false)
        .await
        .map_err(answer)?;
    Ok(change.into())
}

/// What is wrong with an entry of a batch, before any of it is written.
fn check_added(body: &DocRelationshipBody) -> Served<()> {
    if body.collection.is_empty() {
        return Err(bad_request("collection name can't be empty"));
    }
    if body.target_actor.is_empty() || body.doc_id.is_empty() || body.relation.is_empty() {
        return Err(bad_request(
            "missing a required argument needed to add doc actor relationship.",
        ));
    }
    if body.relation == "owner" {
        return Err(bad_request(
            "failed to add document actor relationship with acp: \
             OPERATION_FORBIDDEN: cannot add owner relation",
        ));
    }
    Ok(())
}

/// Adds several relationships, in order, once every entry is well formed. A
/// refusal of the core stops the request without undoing the entries before
/// it; in a named transaction the caller may discard them with it.
pub async fn add_doc_relationships(
    client: &dyn Client,
    context: &RequestContext,
    bodies: &[DocRelationshipBody],
) -> Served<Vec<DocRelationshipAddedAnswer>> {
    bodies.iter().try_for_each(check_added)?;
    changing(client, context)?;
    let mut added = Vec::with_capacity(bodies.len());
    for body in bodies {
        added.push(add_doc_relationship(client, context, body).await?);
    }
    Ok(added)
}

/// Go's `DeleteDACActorRelationship`.
pub async fn delete_doc_relationship(
    client: &dyn Client,
    context: &RequestContext,
    body: &DocRelationshipBody,
) -> Served<DocRelationshipDeletedAnswer> {
    let change = changing(client, context)?
        .change_doc_relationship(context, relationship(body), true)
        .await
        .map_err(answer)?;
    Ok(change.into())
}

/// Whether the relationship holds exactly, as the caller sees it.
pub async fn has_doc_relationship(
    client: &dyn Client,
    context: &RequestContext,
    body: &DocRelationshipBody,
) -> Served<bool> {
    identified(context)?;
    let required = [
        &body.collection,
        &body.doc_id,
        &body.relation,
        &body.target_actor,
    ];
    if required.iter().any(|value| value.is_empty()) {
        return Err(bad_request(
            "collection, docID, relation and targetActor are required",
        ));
    }
    served(client)?
        .observe_doc_relationship(context, relationship(body))
        .await
        .map_err(answer)
}

/// Every relationship on a document, for its owner or a holder of a relation
/// that manages one on its resource.
pub async fn list_doc_relationships(
    client: &dyn Client,
    context: &RequestContext,
    collection: &str,
    doc_id: &str,
) -> Served<Vec<acp::DocumentRelationship>> {
    identified(context)?;
    if collection.is_empty() || doc_id.is_empty() {
        return Err(bad_request("collection and docID are required"));
    }
    served(client)?
        .list_doc_relationships(context, collection, doc_id)
        .await
        .map_err(answer)
}
