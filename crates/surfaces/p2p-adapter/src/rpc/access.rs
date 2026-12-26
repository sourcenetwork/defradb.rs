//! The operations on policies, document relationships and node access control:
//! each runs the function the HTTP route runs, from `db::client::serve`, and
//! answers its JSON.

use db::client::serve;
use db::client::wire::{
    CollectionRelationshipBody, DocDecisionBody, DocRelationshipBody, NodeRelationshipBody,
    OwnDocumentsBody,
};
use defra_core::{RequestContext, P2P_API_REFUSED};
use query::txn::SourcePermission;
use serde::{Deserialize, Serialize};

use super::dispatch::{json, live, refused, RpcService};
use super::exact;
use super::frame::Failure;
use super::schema::{answer, done, in_txn, outside_txn};

/// One access control operation with its arguments. The bodies HTTP takes
/// ignore a field they do not know; a call that carries one is refused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Access {
    /// `policy` is the policy's text. A remote provider derives the ID from
    /// `nonce`, 64 hexadecimal characters.
    AddPolicy {
        policy: String,
        #[serde(default)]
        nonce: Option<String>,
    },
    ListPolicies,
    GetPolicy {
        id: String,
    },
    /// The light client status of the remote document access provider.
    DocumentAcpStatus,
    /// Previews a document access decision.
    #[serde(deserialize_with = "exact::decision")]
    DecideDocAccess(DocDecisionBody),
    /// Which documents the caller owns, read in the transaction it names.
    OwnDocuments(OwnDocumentsBody),
    #[serde(deserialize_with = "exact::doc_relationship")]
    AddDocRelationship(DocRelationshipBody),
    #[serde(deserialize_with = "exact::doc_relationships")]
    AddDocRelationships(Vec<DocRelationshipBody>),
    #[serde(deserialize_with = "exact::doc_relationship")]
    DeleteDocRelationship(DocRelationshipBody),
    #[serde(deserialize_with = "exact::doc_relationship")]
    HasDocRelationship(DocRelationshipBody),
    ListDocRelationships {
        collection: String,
        doc_id: String,
    },
    NodeAcpStatus,
    /// Every way `subject` holds each node permission.
    ExplainNodeAcp {
        subject: String,
    },
    EnableNodeAcp {
        owner_did: String,
    },
    DisableNodeAcp,
    ReEnableNodeAcp,
    #[serde(deserialize_with = "exact::node_relationship")]
    AddNodeRelationship(NodeRelationshipBody),
    #[serde(deserialize_with = "exact::node_relationships")]
    AddNodeRelationships(Vec<NodeRelationshipBody>),
    #[serde(deserialize_with = "exact::node_relationship")]
    DeleteNodeRelationship(NodeRelationshipBody),
    /// Stages a change of one source grant in the transaction the call names.
    ChangeSourcePermission(SourcePermission),
    #[serde(deserialize_with = "exact::collection_relationship")]
    AddCollectionRelationship(CollectionRelationshipBody),
    #[serde(deserialize_with = "exact::collection_relationship")]
    DeleteCollectionRelationship(CollectionRelationshipBody),
}

impl Access {
    /// Whether losing the answer leaves something undecided.
    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::AddPolicy { .. }
            | Self::AddDocRelationship(_)
            | Self::AddDocRelationships(_)
            | Self::DeleteDocRelationship(_)
            | Self::DisableNodeAcp
            | Self::ReEnableNodeAcp
            | Self::AddNodeRelationship(_)
            | Self::AddNodeRelationships(_)
            | Self::DeleteNodeRelationship(_)
            | Self::ChangeSourcePermission(_)
            | Self::AddCollectionRelationship(_)
            | Self::DeleteCollectionRelationship(_) => true,
            Self::ListPolicies
            | Self::GetPolicy { .. }
            | Self::DocumentAcpStatus
            | Self::DecideDocAccess(_)
            | Self::OwnDocuments(_)
            | Self::HasDocRelationship(_)
            | Self::ListDocRelationships { .. }
            | Self::NodeAcpStatus
            | Self::ExplainNodeAcp { .. }
            // It never changes anything for a peer.
            | Self::EnableNodeAcp { .. } => false,
        }
    }

    /// Whether the operation asks the document access provider, which another
    /// machine may run.
    pub(super) fn asks_provider(&self) -> bool {
        match self {
            Self::AddPolicy { .. }
            | Self::GetPolicy { .. }
            | Self::DecideDocAccess(_)
            | Self::OwnDocuments(_)
            | Self::AddDocRelationship(_)
            | Self::AddDocRelationships(_)
            | Self::DeleteDocRelationship(_)
            | Self::HasDocRelationship(_)
            | Self::ListDocRelationships { .. } => true,
            // Both read what this node keeps of the provider.
            Self::ListPolicies
            | Self::DocumentAcpStatus
            | Self::NodeAcpStatus
            | Self::ExplainNodeAcp { .. }
            | Self::EnableNodeAcp { .. }
            | Self::DisableNodeAcp
            | Self::ReEnableNodeAcp
            | Self::AddNodeRelationship(_)
            | Self::AddNodeRelationships(_)
            | Self::DeleteNodeRelationship(_)
            | Self::ChangeSourcePermission(_)
            | Self::AddCollectionRelationship(_)
            | Self::DeleteCollectionRelationship(_) => false,
        }
    }

    /// Whether the operation runs in the transaction a call names.
    #[doc(hidden)]
    pub fn runs_in_transaction(&self) -> bool {
        match self {
            Self::OwnDocuments(_)
            | Self::AddDocRelationship(_)
            | Self::AddDocRelationships(_)
            | Self::DeleteDocRelationship(_)
            | Self::ChangeSourcePermission(_)
            | Self::AddCollectionRelationship(_)
            | Self::DeleteCollectionRelationship(_) => true,
            Self::AddPolicy { .. }
            | Self::ListPolicies
            | Self::GetPolicy { .. }
            | Self::DocumentAcpStatus
            | Self::DecideDocAccess(_)
            | Self::HasDocRelationship(_)
            | Self::ListDocRelationships { .. }
            | Self::NodeAcpStatus
            | Self::ExplainNodeAcp { .. }
            | Self::EnableNodeAcp { .. }
            | Self::DisableNodeAcp
            | Self::ReEnableNodeAcp
            | Self::AddNodeRelationship(_)
            | Self::AddNodeRelationships(_)
            | Self::DeleteNodeRelationship(_) => false,
        }
    }
}

impl RpcService {
    /// The JSON answer of `operation`, empty where the HTTP route answers
    /// without a body.
    pub(super) async fn run_access(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: Access,
    ) -> Result<Vec<u8>, Failure> {
        live(context)?;
        if !operation.runs_in_transaction() {
            outside_txn(&txn, "this access control operation")?;
        }
        let context = &in_txn(context, txn)?;
        let executor = self.executor.as_ref();
        let client = self.client.as_ref();
        match operation {
            Access::AddPolicy { policy, nonce } => {
                answer(serve::add_policy(executor, context, &policy, nonce.as_deref()).await)
            }
            Access::ListPolicies => answer(serve::list_policies(executor, context).await),
            Access::GetPolicy { id } => answer(serve::get_policy(executor, context, &id).await),
            Access::DocumentAcpStatus => {
                answer(serve::document_acp_status(executor, context).await)
            }
            Access::DecideDocAccess(body) => {
                answer(serve::decide_doc_access(client, context, &body).await)
            }
            Access::OwnDocuments(body) => {
                let documents = serve::own_documents(executor, context, &body).await;
                match documents {
                    // HTTP answers 400 for any failure, and never has this one.
                    Err(error) if error.message == P2P_API_REFUSED => Err(refused(error.message)),
                    documents => answer(documents),
                }
            }
            Access::AddDocRelationship(body) => {
                answer(serve::add_doc_relationship(client, context, &body).await)
            }
            Access::AddDocRelationships(bodies) => {
                answer(serve::add_doc_relationships(client, context, &bodies).await)
            }
            Access::DeleteDocRelationship(body) => {
                answer(serve::delete_doc_relationship(client, context, &body).await)
            }
            Access::HasDocRelationship(body) => {
                answer(serve::has_doc_relationship(client, context, &body).await)
            }
            Access::ListDocRelationships { collection, doc_id } => {
                answer(serve::list_doc_relationships(client, context, &collection, &doc_id).await)
            }
            Access::NodeAcpStatus => answer(serve::node_acp_status(executor, context).await),
            Access::ExplainNodeAcp { subject } => {
                answer(serve::explain_node_acp(executor, context, &subject).await)
            }
            Access::EnableNodeAcp { owner_did } => {
                done(serve::enable_node_acp(&self.database, context, &owner_did).await)
            }
            Access::DisableNodeAcp => {
                done(serve::disable_node_acp(executor, context).await)?;
                json(&())
            }
            Access::ReEnableNodeAcp => {
                done(serve::re_enable_node_acp(executor, context).await)?;
                json(&())
            }
            Access::AddNodeRelationship(body) => {
                answer(serve::add_node_relationship(executor, context, &body).await)
            }
            Access::AddNodeRelationships(bodies) => {
                answer(serve::add_node_relationships(executor, context, &bodies).await)
            }
            Access::DeleteNodeRelationship(body) => {
                answer(serve::delete_node_relationship(executor, context, &body).await)
            }
            Access::ChangeSourcePermission(change) => {
                answer(serve::change_source_permission(executor, context, &change).await)
            }
            Access::AddCollectionRelationship(body) => {
                answer(serve::add_collection_relationship(executor, context, &body).await)
            }
            Access::DeleteCollectionRelationship(body) => {
                answer(serve::delete_collection_relationship(executor, context, &body).await)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
    fn an_argument_with_a_field_no_operation_has_is_refused() {
        let document = json!({
            "collection": "Users", "doc_id": "d", "relation": "reader", "target_actor": "*",
        });
        let decision = json!({
            "actor": "a", "permission": "read", "policyID": "p", "resourceName": "r", "docID": "d",
        });
        let node = json!({ "Relation": "admin", "TargetActor": "*" });
        let collection = json!({ "Collection": "Users", "Relation": "reader", "TargetActor": "a" });
        for (operation, body, listed) in [
            ("DecideDocAccess", &decision, false),
            ("AddDocRelationship", &document, false),
            ("AddDocRelationships", &document, true),
            ("DeleteDocRelationship", &document, false),
            ("HasDocRelationship", &document, false),
            ("AddNodeRelationship", &node, false),
            ("AddNodeRelationships", &node, true),
            ("DeleteNodeRelationship", &node, false),
            ("AddCollectionRelationship", &collection, false),
            ("DeleteCollectionRelationship", &collection, false),
        ] {
            let decode = |body: serde_json::Value| {
                let body = match listed {
                    true => json!([body]),
                    false => body,
                };
                serde_json::from_value::<Access>(json!({ operation: body }))
            };
            decode(body.clone()).unwrap();
            let mut more = body.clone();
            more["expires"] = json!(1);
            let error = decode(more).unwrap_err().to_string();
            assert!(
                error.contains("unknown field `expires`"),
                "{operation}: {error}"
            );
        }
    }

    /// Every name HTTP takes for a field, Go's among them, names it in a call.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
    fn a_field_has_every_name_it_has_over_http() {
        let document = json!({
            "collection": "Users", "doc_id": "d", "relation": "reader", "target_actor": "*",
        });
        let decision = json!({
            "actor": "a", "permission": "read", "policyID": "p", "resourceName": "r", "docID": "d",
        });
        let http = serde_json::from_value::<DocRelationshipBody>(document.clone()).unwrap();
        for (field, name) in [
            ("collection", "CollectionName"),
            ("doc_id", "DocID"),
            ("doc_id", "docID"),
            ("relation", "Relation"),
            ("target_actor", "TargetActor"),
            ("target_actor", "actor"),
        ] {
            let mut body = document.clone();
            body[name] = body.as_object_mut().unwrap().remove(field).unwrap();
            assert_eq!(
                serde_json::from_value::<DocRelationshipBody>(body.clone()).unwrap(),
                http
            );
            let call = serde_json::from_value::<Access>(json!({ "HasDocRelationship": body }));
            assert_eq!(call.unwrap(), Access::HasDocRelationship(http.clone()));
        }
        let http = serde_json::from_value::<DocDecisionBody>(decision.clone()).unwrap();
        for (field, name) in [
            ("policyID", "policy_id"),
            ("resourceName", "resource_name"),
            ("docID", "doc_id"),
        ] {
            let mut body = decision.clone();
            body[name] = body.as_object_mut().unwrap().remove(field).unwrap();
            assert_eq!(
                serde_json::from_value::<DocDecisionBody>(body.clone()).unwrap(),
                http
            );
            let call = serde_json::from_value::<Access>(json!({ "DecideDocAccess": body }));
            assert_eq!(call.unwrap(), Access::DecideDocAccess(http.clone()));
        }
    }
}
