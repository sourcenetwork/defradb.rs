//! The client's access control operations: one method per operation, answering
//! the core's types.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use db::client::wire::{
    ActorRelationshipAddedAnswer, ActorRelationshipDeletedAnswer, CollectionRelationshipBody,
    DocDecisionAnswer, DocDecisionBody, DocRelationshipAddedAnswer, DocRelationshipBody,
    DocRelationshipDeletedAnswer, NodeAcpStatusAnswer, NodeRelationshipBody, OwnDocumentsAnswer,
    OwnDocumentsBody, PolicyAnswer, PolicyIdAnswer, SourcePermissionAnswer,
};
use defra_core::TxnId;
use query::txn::SourcePermission;

use super::access::Access;
use super::client::{CallError, RpcClient};
use super::frame::Operation;

impl RpcClient {
    async fn access<T>(&self, txn: Option<TxnId>, operation: Access) -> Result<T, CallError>
    where
        T: serde::de::DeserializeOwned,
    {
        self.json(txn, Operation::Access(operation)).await
    }

    /// The ID of the policy added; `nonce` is for a remote provider alone.
    pub async fn add_policy(
        &self,
        policy: &str,
        nonce: Option<&str>,
    ) -> Result<PolicyIdAnswer, CallError> {
        let operation = Access::AddPolicy {
            policy: policy.to_owned(),
            nonce: nonce.map(str::to_owned),
        };
        self.access(None, operation).await
    }

    pub async fn list_policies(&self) -> Result<Vec<PolicyAnswer>, CallError> {
        self.access(None, Access::ListPolicies).await
    }

    pub async fn get_policy(&self, id: &str) -> Result<PolicyAnswer, CallError> {
        self.access(None, Access::GetPolicy { id: id.to_owned() })
            .await
    }

    pub async fn document_acp_status(&self) -> Result<acp::LightClientStatus, CallError> {
        self.access(None, Access::DocumentAcpStatus).await
    }

    pub async fn decide_doc_access(
        &self,
        decision: DocDecisionBody,
    ) -> Result<DocDecisionAnswer, CallError> {
        self.access(None, Access::DecideDocAccess(decision)).await
    }

    /// Which of `documents` the caller owns, read in `txn`, which it needs.
    pub async fn own_documents(
        &self,
        documents: OwnDocumentsBody,
        txn: Option<TxnId>,
    ) -> Result<OwnDocumentsAnswer, CallError> {
        self.access(txn, Access::OwnDocuments(documents)).await
    }

    pub async fn add_doc_relationship(
        &self,
        relationship: DocRelationshipBody,
        txn: Option<TxnId>,
    ) -> Result<DocRelationshipAddedAnswer, CallError> {
        self.access(txn, Access::AddDocRelationship(relationship))
            .await
    }

    pub async fn add_doc_relationships(
        &self,
        relationships: Vec<DocRelationshipBody>,
        txn: Option<TxnId>,
    ) -> Result<Vec<DocRelationshipAddedAnswer>, CallError> {
        self.access(txn, Access::AddDocRelationships(relationships))
            .await
    }

    pub async fn delete_doc_relationship(
        &self,
        relationship: DocRelationshipBody,
        txn: Option<TxnId>,
    ) -> Result<DocRelationshipDeletedAnswer, CallError> {
        self.access(txn, Access::DeleteDocRelationship(relationship))
            .await
    }

    pub async fn has_doc_relationship(
        &self,
        relationship: DocRelationshipBody,
    ) -> Result<bool, CallError> {
        self.access(None, Access::HasDocRelationship(relationship))
            .await
    }

    pub async fn list_doc_relationships(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> Result<Vec<acp::DocumentRelationship>, CallError> {
        self.access(
            None,
            Access::ListDocRelationships {
                collection: collection.to_owned(),
                doc_id: doc_id.to_owned(),
            },
        )
        .await
    }

    pub async fn node_acp_status(&self) -> Result<NodeAcpStatusAnswer, CallError> {
        self.access(None, Access::NodeAcpStatus).await
    }

    pub async fn explain_node_acp(
        &self,
        subject: &str,
    ) -> Result<Vec<acp::nac::PermissionProvenance>, CallError> {
        self.access(
            None,
            Access::ExplainNodeAcp {
                subject: subject.to_owned(),
            },
        )
        .await
    }

    /// Succeeds where node access control is on, and changes nothing: a peer
    /// neither sets it up nor, with this, turns it on again. `owner_did` must
    /// be the caller.
    pub async fn enable_node_acp(&self, owner_did: &str) -> Result<(), CallError> {
        let operation = Operation::Access(Access::EnableNodeAcp {
            owner_did: owner_did.to_owned(),
        });
        self.call(None, operation).await.map(drop)
    }

    pub async fn disable_node_acp(&self) -> Result<(), CallError> {
        self.access(None, Access::DisableNodeAcp).await
    }

    pub async fn re_enable_node_acp(&self) -> Result<(), CallError> {
        self.access(None, Access::ReEnableNodeAcp).await
    }

    pub async fn add_node_relationship(
        &self,
        relationship: NodeRelationshipBody,
    ) -> Result<ActorRelationshipAddedAnswer, CallError> {
        self.access(None, Access::AddNodeRelationship(relationship))
            .await
    }

    pub async fn add_node_relationships(
        &self,
        relationships: Vec<NodeRelationshipBody>,
    ) -> Result<Vec<ActorRelationshipAddedAnswer>, CallError> {
        self.access(None, Access::AddNodeRelationships(relationships))
            .await
    }

    pub async fn delete_node_relationship(
        &self,
        relationship: NodeRelationshipBody,
    ) -> Result<ActorRelationshipDeletedAnswer, CallError> {
        self.access(None, Access::DeleteNodeRelationship(relationship))
            .await
    }

    /// Stages `change` in `txn`, which it needs.
    pub async fn change_source_permission(
        &self,
        change: SourcePermission,
        txn: Option<TxnId>,
    ) -> Result<SourcePermissionAnswer, CallError> {
        self.access(txn, Access::ChangeSourcePermission(change))
            .await
    }

    pub async fn add_collection_relationship(
        &self,
        relationship: CollectionRelationshipBody,
        txn: Option<TxnId>,
    ) -> Result<ActorRelationshipAddedAnswer, CallError> {
        self.access(txn, Access::AddCollectionRelationship(relationship))
            .await
    }

    pub async fn delete_collection_relationship(
        &self,
        relationship: CollectionRelationshipBody,
        txn: Option<TxnId>,
    ) -> Result<ActorRelationshipDeletedAnswer, CallError> {
        self.access(txn, Access::DeleteCollectionRelationship(relationship))
            .await
    }
}
