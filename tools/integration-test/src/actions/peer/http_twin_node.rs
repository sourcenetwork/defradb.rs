//! The HTTP requests of the operations on a node itself.

use defra_p2p_adapter::rpc::node::NodeOperation;
use http::Method as M;

use super::http_twin::Twin;

pub(super) fn twin(operation: &NodeOperation) -> Twin {
    match operation {
        NodeOperation::Version => Twin::new(M::GET, "version"),
        NodeOperation::Schema => Twin::new(M::GET, "schema"),
        NodeOperation::Options => Twin::new(M::GET, "node/options"),
        NodeOperation::Identity => Twin::new(M::GET, "node/identity"),
        NodeOperation::StorageStats { versions } => Twin::new(M::GET, "storage/stats")
            .query("versions", versions.then(|| "true".to_owned())),
        NodeOperation::SignedBlock { cid } => {
            Twin::new(M::GET, "block/signed").query("cid", Some(cid.clone()))
        }
        NodeOperation::VerifyBlockSignature {
            cid,
            public_key,
            key_type,
        } => Twin::new(M::GET, "block/verify-signature")
            .query("cid", Some(cid.clone()))
            .query("public-key", Some(public_key.clone()))
            .query("type", key_type.clone()),
        NodeOperation::VerifyBatch(body) => Twin::new(M::POST, "batch/verify").json(body),
        NodeOperation::StartBatch => Twin::new(M::POST, "batch/start"),
        NodeOperation::SignBatch => Twin::new(M::POST, "batch/sign"),
        NodeOperation::Dump => Twin::new(M::GET, "debug/dump"),
        NodeOperation::Purge => Twin::new(M::POST, "purge"),
    }
}
