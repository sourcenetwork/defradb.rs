//! The operations on the node itself: its version, schema, options and
//! identity, its storage statistics, signed blocks and their verification,
//! batch signature verification, the dump and the purge. Each runs the
//! function the HTTP route runs, from `db::client::serve`, and answers its
//! body.

use acp::nac::NodePermission;
use db::client::serve;
use db::client::wire::BatchVerifyBody;
use db::database::storage_stats::StorageStatsScans;
use defra_core::RequestContext;
use serde::{Deserialize, Serialize};

use super::dispatch::{json, live, refused, RpcService, NODE_DOES_NOT_SIGN};
use super::exact;
use super::frame::Failure;
use super::schema::{answer, outside_txn};

/// What a node operation that was asked to run in a transaction is told.
const NODE_OPERATION: &str = "this node operation";

/// What a storage statistics scan that was asked to run in a transaction is
/// told, as over HTTP.
const STATISTICS_IN_TRANSACTION: &str = "storage statistics do not run in a transaction";

/// One operation on the node itself with its arguments. The body of a batch
/// verification HTTP takes ignores a field it does not know; a call that
/// carries one is refused.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum NodeOperation {
    Version,
    /// The GraphQL schema of the node's collections, as text.
    Schema,
    /// The options the node was started with, as its host sanitized them.
    Options,
    Identity,
    /// The statistics of the node's storage; `versions` also counts each
    /// document's versions.
    StorageStats {
        #[serde(default)]
        versions: bool,
    },
    /// A block and its signature, for the caller to verify.
    SignedBlock {
        cid: String,
    },
    /// `key_type` is `ed25519`, `secp256k1`, `secp256r1` or `mldsa65`, and
    /// `secp256k1` when it names none.
    VerifyBlockSignature {
        cid: String,
        public_key: String,
        #[serde(default)]
        key_type: Option<String>,
    },
    #[serde(deserialize_with = "exact::batch_verify")]
    VerifyBatch(BatchVerifyBody),
    /// The node signs nothing for a peer: both refuse.
    StartBatch,
    SignBatch,
    Dump,
    /// Has the node's host wipe the store and restart the node.
    Purge,
}

impl NodeOperation {
    /// Whether losing the answer leaves something undecided.
    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::Purge => true,
            Self::Version
            | Self::Schema
            | Self::Options
            | Self::Identity
            | Self::StorageStats { .. }
            | Self::SignedBlock { .. }
            | Self::VerifyBlockSignature { .. }
            | Self::VerifyBatch(_)
            | Self::StartBatch
            | Self::SignBatch
            | Self::Dump => false,
        }
    }

    /// Whether the operation reads the store beyond its permission, and so
    /// runs on a database worker, as its HTTP route does.
    pub(super) fn reads_store(&self) -> bool {
        match self {
            Self::Schema
            | Self::StorageStats { .. }
            | Self::SignedBlock { .. }
            | Self::VerifyBlockSignature { .. }
            | Self::Dump => true,
            Self::Version
            | Self::Options
            | Self::Identity
            | Self::VerifyBatch(_)
            | Self::StartBatch
            | Self::SignBatch
            | Self::Purge => false,
        }
    }
}

impl RpcService {
    /// The answer of `operation`, empty where the HTTP route answers without
    /// a body. No node operation has a form in a transaction, which no HTTP
    /// route of them honours either.
    pub(super) async fn run_node(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: NodeOperation,
    ) -> Result<Vec<u8>, Failure> {
        live(context)?;
        if !matches!(operation, NodeOperation::StorageStats { .. }) {
            outside_txn(&txn, NODE_OPERATION)?;
        }
        match operation {
            NodeOperation::Version => {
                self.require_node_acp(context).await?;
                json(&serve::version())
            }
            NodeOperation::Schema => {
                self.check_permission(context, NodePermission::CollectionGet)
                    .await?;
                let sdl = serve::schema(self.executor.as_ref()).await;
                Ok(sdl.map_err(Failure::from)?.into_bytes())
            }
            NodeOperation::Options => {
                self.require_node_acp(context).await?;
                answer(serve::node_options(self.node_options.as_ref()))
            }
            NodeOperation::Identity => {
                self.require_node_acp(context).await?;
                json(&serve::node_identity(self.node_identity_did.as_deref()))
            }
            NodeOperation::StorageStats { versions } => {
                self.check_permission(context, NodePermission::DocumentRead)
                    .await?;
                // After the permission, as over HTTP.
                if txn.is_some() {
                    return Err(Failure::new(400, STATISTICS_IN_TRANSACTION));
                }
                let scans = StorageStatsScans::of_database(&self.database);
                answer(serve::storage_stats(&scans, versions).await)
            }
            NodeOperation::SignedBlock { cid } => {
                answer(serve::signed_block(self.client.as_ref(), context, &cid).await)
            }
            NodeOperation::VerifyBlockSignature {
                cid,
                public_key,
                key_type,
            } => {
                let verified = serve::verify_block_signature(
                    self.client.as_ref(),
                    context,
                    &cid,
                    &public_key,
                    key_type.as_deref(),
                )
                .await;
                verified.map_err(Failure::from)?;
                Ok(Vec::new())
            }
            NodeOperation::VerifyBatch(body) => {
                self.require_node_acp(context).await?;
                answer(serve::verify_batch(body))
            }
            NodeOperation::StartBatch | NodeOperation::SignBatch => {
                self.require_node_acp(context).await?;
                Err(Failure::new(400, NODE_DOES_NOT_SIGN))
            }
            NodeOperation::Dump => answer(serve::dump(self.client.as_ref(), context).await),
            NodeOperation::Purge => {
                self.check_permission(context, NodePermission::DocumentUpdate)
                    .await?;
                serve::purge(self.purge.as_deref(), self.collection_management)
                    .map_err(Failure::from)?;
                Ok(Vec::new())
            }
        }
    }

    /// Refuses a peer's call while the node's access control is off, for an
    /// operation that asks the core for no permission.
    async fn require_node_acp(&self, context: &RequestContext) -> Result<(), Failure> {
        let required = self.database.require_node_acp(context).await;
        required.map_err(|error| refused(error.to_string()))
    }

    /// The core's decision whether the caller holds `permission`.
    pub(super) async fn check_permission(
        &self,
        context: &RequestContext,
        permission: NodePermission,
    ) -> Result<(), Failure> {
        let checked = self
            .database
            .check_node_access_as(context, permission)
            .await;
        checked.map_err(|error| refused(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::frame::Operation;
    use serde_json::json;

    fn every_operation() -> Vec<NodeOperation> {
        let body = || BatchVerifyBody {
            sig_type: "EdDSA".into(),
            identity: "ab".into(),
            value: vec![1],
            merkle_root: vec![2],
            cid_count: 0,
            cids: Vec::new(),
        };
        let listed = vec![
            NodeOperation::Version,
            NodeOperation::Schema,
            NodeOperation::Options,
            NodeOperation::Identity,
            NodeOperation::StorageStats { versions: false },
            NodeOperation::SignedBlock { cid: "c".into() },
            NodeOperation::VerifyBlockSignature {
                cid: "c".into(),
                public_key: "k".into(),
                key_type: None,
            },
            NodeOperation::VerifyBatch(body()),
            NodeOperation::StartBatch,
            NodeOperation::SignBatch,
            NodeOperation::Dump,
            NodeOperation::Purge,
        ];
        for operation in &listed {
            match operation {
                NodeOperation::Version
                | NodeOperation::Schema
                | NodeOperation::Options
                | NodeOperation::Identity
                | NodeOperation::StorageStats { .. }
                | NodeOperation::SignedBlock { .. }
                | NodeOperation::VerifyBlockSignature { .. }
                | NodeOperation::VerifyBatch(_)
                | NodeOperation::StartBatch
                | NodeOperation::SignBatch
                | NodeOperation::Dump
                | NodeOperation::Purge => {}
            }
        }
        listed
    }

    /// Only a purge leaves something undecided when its answer is lost, and
    /// no node operation writes a block or manages collections, so none is
    /// refused to a node in Vera mode or to one without collection management.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.node")]
    fn only_a_purge_may_write_and_no_node_operation_writes_blocks_or_manages_collections() {
        for operation in every_operation() {
            let purge = operation == NodeOperation::Purge;
            let operation = Operation::Node(operation);
            assert_eq!(operation.may_write(), purge, "{operation:?}");
            assert!(!operation.may_write_blocks(), "{operation:?}");
            assert!(!operation.manages_collections(), "{operation:?}");
        }
    }

    /// A missing `versions` is off, as a missing query parameter is over HTTP;
    /// a misspelt field is refused where HTTP, like Go, ignores it.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
    #[mantra_macros::req_test("defra.net.p2p_rpc.node")]
    fn a_node_operation_with_a_field_it_does_not_have_is_refused() {
        let decode =
            |operation: serde_json::Value| serde_json::from_value::<NodeOperation>(operation);
        assert_eq!(
            decode(json!({ "StorageStats": {} })).unwrap(),
            NodeOperation::StorageStats { versions: false }
        );
        let batch = json!({
            "sig_type": "EdDSA", "identity": "ab", "value": "01", "merkle_root": "02",
            "cid_count": 0, "cids": [],
        });
        assert!(matches!(
            decode(json!({ "VerifyBatch": batch })).unwrap(),
            NodeOperation::VerifyBatch(body) if body.value == [1] && body.merkle_root == [2]
        ));
        let mut more = batch.clone();
        more["extra"] = json!(1);
        let error = decode(json!({ "VerifyBatch": more }))
            .unwrap_err()
            .to_string();
        assert!(error.contains("unknown field `extra`"), "{error}");
        for operation in [
            json!({ "StorageStats": { "version": true } }),
            json!({ "SignedBlock": { "cid": "c", "extra": 1 } }),
        ] {
            let error = decode(operation).unwrap_err().to_string();
            assert!(error.contains("unknown field"), "{error}");
        }
    }
}
