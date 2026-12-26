//! The client's operations on a peer's own node: one method per operation.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use db::client::wire::{BatchVerifyBody, NodeIdentityAnswer, SignedBlockAnswer};
use serde_json::{Map, Value};

use super::client::{CallError, RpcClient};
use super::frame::Operation;
use super::node::NodeOperation;

impl RpcClient {
    async fn node<T>(&self, operation: NodeOperation) -> Result<T, CallError>
    where
        T: serde::de::DeserializeOwned,
    {
        self.json(None, Operation::Node(operation)).await
    }

    async fn node_change(&self, operation: NodeOperation) -> Result<(), CallError> {
        let operation = Operation::Node(operation);
        self.call(None, operation).await.map(drop)
    }

    /// The version of the node, with its compatibility metadata.
    pub async fn node_version(&self) -> Result<Value, CallError> {
        self.node(NodeOperation::Version).await
    }

    /// The GraphQL schema of the node's collections.
    pub async fn node_schema(&self) -> Result<String, CallError> {
        let operation = Operation::Node(NodeOperation::Schema);
        let body = self.call(None, operation).await?;
        String::from_utf8(body).map_err(|error| self.no_answer(error, None))
    }

    /// The options the node was started with, as its host sanitized them.
    pub async fn node_options(&self) -> Result<Map<String, Value>, CallError> {
        self.node(NodeOperation::Options).await
    }

    /// The DID the node signs with and its public key, or nothing when it has
    /// no identity.
    pub async fn node_identity(&self) -> Result<Option<NodeIdentityAnswer>, CallError> {
        self.node(NodeOperation::Identity).await
    }

    /// The statistics of the node's storage; `versions` also counts each
    /// document's versions.
    pub async fn storage_stats(&self, versions: bool) -> Result<Value, CallError> {
        self.node(NodeOperation::StorageStats { versions }).await
    }

    /// The block `cid` names and its signature, base64 encoded, to verify.
    pub async fn signed_block(&self, cid: &str) -> Result<SignedBlockAnswer, CallError> {
        let cid = cid.to_owned();
        self.node(NodeOperation::SignedBlock { cid }).await
    }

    /// Has the node verify the signature of block `cid` against `public_key`
    /// of `key_type`, which is `secp256k1` when it names none.
    pub async fn verify_block_signature(
        &self,
        cid: &str,
        public_key: &str,
        key_type: Option<&str>,
    ) -> Result<(), CallError> {
        self.node_change(NodeOperation::VerifyBlockSignature {
            cid: cid.to_owned(),
            public_key: public_key.to_owned(),
            key_type: key_type.map(str::to_owned),
        })
        .await
    }

    /// Has the node verify a batch signature against the CIDs it covers.
    pub async fn verify_batch(&self, body: BatchVerifyBody) -> Result<(), CallError> {
        self.node_change(NodeOperation::VerifyBatch(body)).await
    }

    /// The node starts no batch for a peer: it always refuses.
    pub async fn start_batch(&self) -> Result<(), CallError> {
        self.node_change(NodeOperation::StartBatch).await
    }

    /// The node signs no batch for a peer: it always refuses.
    pub async fn sign_batch(&self) -> Result<(), CallError> {
        self.node_change(NodeOperation::SignBatch).await
    }

    /// Every key of the node's store, as lines. Only a node in development
    /// mode serves it.
    pub async fn dump(&self) -> Result<Vec<String>, CallError> {
        self.node(NodeOperation::Dump).await
    }

    /// Has the node's host wipe its store and restart it, once the node has
    /// answered.
    pub async fn purge(&self) -> Result<(), CallError> {
        self.node_change(NodeOperation::Purge).await
    }
}
