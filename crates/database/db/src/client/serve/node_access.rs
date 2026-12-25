use acp::nac::NacStatus;
use defra_core::RequestContext;
use identity::Did;
use query::error::{AnswerKind, ErrorAnswer};
use query::executor::QueryExecutor;
use query::txn::SourcePermission;

use super::document_access::TRANSACTION_REQUIRED;
use super::{query_answer, Served};
use crate::client::wire::{
    ActorRelationshipAddedAnswer, ActorRelationshipDeletedAnswer, CollectionRelationshipBody,
    NodeAcpStatusAnswer, NodeRelationshipBody, SourcePermissionAnswer,
};

/// What a node without a node access control manager answers, with status 503,
/// to a request to enable it.
pub const NODE_ACP_UNAVAILABLE: &str = "NAC (Node Access Control) is not enabled. \
     Start the server with --node-acp-enable to use this feature.";

fn bad_request(message: impl Into<String>) -> ErrorAnswer {
    ErrorAnswer::new(AnswerKind::BadRequest, message)
}

/// Go's `GetNACStatus`.
pub async fn node_acp_status(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<NodeAcpStatusAnswer> {
    executor
        .nac_status_as(context)
        .await
        .map(|status| NodeAcpStatusAnswer {
            status: status.to_string(),
        })
        .map_err(query_answer)
}

/// Every way `subject` holds each node permission: for the subject itself, an
/// admin or a holder of `NacStatus`.
pub async fn explain_node_acp(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    subject: &str,
) -> Served<Vec<acp::nac::PermissionProvenance>> {
    executor
        .explain_nac_subject_as(context, subject)
        .await
        .map_err(query_answer)
}

/// The owner a request sets node access control up with, who must be the
/// caller: no one hands a node to somebody else, or takes one for them.
pub fn node_acp_owner(context: &RequestContext, owner_did: &str) -> Served<Did> {
    let owner =
        Did::new(owner_did).map_err(|error| bad_request(format!("invalid OwnerDID: {error}")))?;
    let forbidden = |message| ErrorAnswer::new(AnswerKind::Forbidden, message);
    let caller = context
        .identity()
        .ok_or_else(|| forbidden("authentication required to enable NAC"))?;
    if caller != owner.as_str() {
        tracing::warn!(
            %caller,
            %owner,
            "NAC enable rejected: caller identity does not match OwnerDID"
        );
        return Err(forbidden("caller identity must match OwnerDID"));
    }
    Ok(owner)
}

/// What a peer that asks to enable node access control is answered. Nothing is
/// ever written: a node whose operator never set it up refuses, so no caller
/// takes an open node by asking first, one where it was disabled names the
/// operation that turns it on again, and one where it is on is as asked.
pub async fn enable_node_acp(
    database: &crate::DB,
    context: &RequestContext,
    owner_did: &str,
) -> Served<()> {
    let failed = |error: crate::Error| ErrorAnswer::of_message(error.to_string());
    let unavailable = || ErrorAnswer::new(AnswerKind::ServiceUnavailable, NODE_ACP_UNAVAILABLE);
    // Read before the serving rule, so a switch-off in between is answered by
    // that rule and not by the status.
    let status = match database.nac_manager() {
        Some(manager) => manager.status().await,
        None => NacStatus::NotConfigured,
    };
    database.require_node_acp(context).await.map_err(failed)?;
    if status == NacStatus::NotConfigured {
        return Err(unavailable());
    }
    node_acp_owner(context, owner_did)?;
    match status {
        NacStatus::Enabled => Ok(()),
        NacStatus::DisabledTemporarily => Err(failed(crate::Error::Acp(format!(
            "failed to enable NAC: {}",
            acp::Error::NacTemporarilyDisabled
        )))),
        _ => Err(unavailable()),
    }
}

/// Go's `DisableNAC`.
pub async fn disable_node_acp(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<()> {
    executor.disable_nac_as(context).await.map_err(query_answer)
}

/// Go's `ReEnableNAC`.
pub async fn re_enable_node_acp(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
) -> Served<()> {
    executor
        .re_enable_nac_as(context)
        .await
        .map_err(query_answer)
}

/// Go's `AddNACActorRelationship`.
pub async fn add_node_relationship(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    body: &NodeRelationshipBody,
) -> Served<ActorRelationshipAddedAnswer> {
    executor
        .add_nac_actor_relationship_as(context, &body.relation, &body.target_actor)
        .await
        .map(|existed_already| ActorRelationshipAddedAnswer { existed_already })
        .map_err(query_answer)
}

/// What is wrong with an entry of a batch, before any of it is written: a
/// target given, a node relation other than `owner`, then the target a DID or
/// `*`. These run ahead of everything the core checks first, so the batch,
/// which Go does not have, reports an entry's own error first; a single
/// relationship keeps Go's order.
fn check_added(body: &NodeRelationshipBody) -> Served<()> {
    if body.target_actor.is_empty() {
        return Err(bad_request(
            "acp relationship target actor must not be empty",
        ));
    }
    if !acp::is_valid_nac_relation(&body.relation) || body.relation == "owner" {
        return Err(bad_request("relation not in resource"));
    }
    match body.target_actor == "*" || Did::new(&body.target_actor).is_ok() {
        true => Ok(()),
        false => Err(bad_request("actor must be a valid did")),
    }
}

/// Adds several relationships on the node, in order, once every entry is well
/// formed; a later refusal stops the request without undoing the entries
/// before it.
pub async fn add_node_relationships(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    bodies: &[NodeRelationshipBody],
) -> Served<Vec<ActorRelationshipAddedAnswer>> {
    bodies.iter().try_for_each(check_added)?;
    let mut added = Vec::with_capacity(bodies.len());
    for body in bodies {
        added.push(add_node_relationship(executor, context, body).await?);
    }
    Ok(added)
}

/// Go's `DeleteNACActorRelationship`.
pub async fn delete_node_relationship(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    body: &NodeRelationshipBody,
) -> Served<ActorRelationshipDeletedAnswer> {
    executor
        .delete_nac_actor_relationship_as(context, &body.relation, &body.target_actor)
        .await
        .map(|record_found| ActorRelationshipDeletedAnswer { record_found })
        .map_err(query_answer)
}

/// Stages a change of one source grant in the transaction the caller names.
pub async fn change_source_permission(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    change: &SourcePermission,
) -> Served<SourcePermissionAnswer> {
    if context.txn().is_none() {
        return Err(bad_request(TRANSACTION_REQUIRED));
    }
    if context.identity().is_none() || !context.authorization_valid_now() {
        return Err(ErrorAnswer::new(
            AnswerKind::Unauthorized,
            "authentication required",
        ));
    }
    executor
        .change_nac_source_permission_as(&context.clone().with_dac_bypass(false), change)
        .await
        .map(|changed| SourcePermissionAnswer { changed })
        .map_err(query_answer)
}

/// Grants `reader` on a collection to a named DID
/// (`defra.acp.nac_collection_scope.grants`).
pub async fn add_collection_relationship(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    body: &CollectionRelationshipBody,
) -> Served<ActorRelationshipAddedAnswer> {
    executor
        .add_nac_collection_relationship_as(
            context,
            &body.collection,
            &body.relation,
            &body.target_actor,
        )
        .await
        .map(|existed_already| ActorRelationshipAddedAnswer { existed_already })
        .map_err(query_answer)
}

/// Revokes `reader` on a collection from a named DID
/// (`defra.acp.nac_collection_scope.revoke`).
pub async fn delete_collection_relationship(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    body: &CollectionRelationshipBody,
) -> Served<ActorRelationshipDeletedAnswer> {
    executor
        .delete_nac_collection_relationship_as(
            context,
            &body.collection,
            &body.relation,
            &body.target_actor,
        )
        .await
        .map(|record_found| ActorRelationshipDeletedAnswer { record_found })
        .map_err(query_answer)
}
