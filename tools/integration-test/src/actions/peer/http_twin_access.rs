//! The HTTP requests of the access control operations.

use defra_p2p_adapter::rpc::access::Access;
use http::Method as M;
use serde_json::json;

use super::http_twin::Twin;

pub(super) fn twin(operation: &Access) -> Twin {
    match operation {
        Access::AddPolicy { policy, nonce } => Twin::new(M::POST, "acp/document/policy")
            .query("nonce", nonce.clone())
            .text(policy.clone()),
        Access::ListPolicies => Twin::new(M::GET, "acp/policy"),
        Access::GetPolicy { id } => Twin::new(M::GET, format!("acp/policy/{id}")),
        Access::DocumentAcpStatus => Twin::new(M::GET, "acp/status"),
        Access::DecideDocAccess(body) => Twin::new(M::POST, "acp/document/decide").json(body),
        Access::OwnDocuments(body) => Twin::new(M::POST, "acp/document/is-owner").json(body),
        Access::AddDocRelationship(body) => {
            Twin::new(M::POST, "acp/document/relationship").json(body)
        }
        Access::AddDocRelationships(bodies) => {
            Twin::new(M::POST, "acp/document/relationships").json(bodies)
        }
        Access::DeleteDocRelationship(body) => {
            Twin::new(M::DELETE, "acp/document/relationship").json(body)
        }
        Access::HasDocRelationship(body) => Twin::new(M::GET, "acp/document/relationship")
            .query("collection", Some(body.collection.clone()))
            .query("docID", Some(body.doc_id.clone()))
            .query("relation", Some(body.relation.clone()))
            .query("targetActor", Some(body.target_actor.clone())),
        Access::ListDocRelationships { collection, doc_id } => {
            Twin::new(M::GET, "acp/document/relationships")
                .query("collection", Some(collection.clone()))
                .query("docID", Some(doc_id.clone()))
        }
        Access::NodeAcpStatus => Twin::new(M::GET, "acp/node/status"),
        Access::ExplainNodeAcp { subject } => {
            Twin::new(M::GET, "acp/node/explain").query("subject", Some(subject.clone()))
        }
        Access::EnableNodeAcp { owner_did } => {
            Twin::new(M::POST, "acp/node/enable").json(&json!({ "OwnerDID": owner_did }))
        }
        Access::DisableNodeAcp => Twin::new(M::POST, "acp/node/disable"),
        Access::ReEnableNodeAcp => Twin::new(M::POST, "acp/node/re-enable"),
        Access::AddNodeRelationship(body) => Twin::new(M::POST, "acp/node/relationship").json(body),
        Access::AddNodeRelationships(bodies) => {
            Twin::new(M::POST, "acp/node/relationships").json(bodies)
        }
        Access::DeleteNodeRelationship(body) => {
            Twin::new(M::DELETE, "acp/node/relationship").json(body)
        }
        Access::ChangeSourcePermission(change) => {
            Twin::new(M::POST, "acp/node/source-permission").json(change)
        }
        Access::AddCollectionRelationship(body) => {
            Twin::new(M::POST, "acp/collection/relationship").json(body)
        }
        Access::DeleteCollectionRelationship(body) => {
            Twin::new(M::DELETE, "acp/collection/relationship").json(body)
        }
    }
}
