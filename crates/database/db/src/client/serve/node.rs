//! The operations on the node itself: its version, schema, options and
//! identity, storage statistics, signed blocks and their verification, batch
//! signature verification, the dump and the purge.

use std::sync::Arc;

use base64::Engine as _;
use defra_core::RequestContext;
use query::error::{AnswerKind, ErrorAnswer};
use query::executor::QueryExecutor;
use serde_json::{Map, Value};

use super::{answer, Served, COLLECTION_MANAGEMENT_OFF};
use crate::client::wire::{BatchVerifyBody, NodeIdentityAnswer, SignedBlockAnswer};
use crate::database::storage_stats::{StorageStats, StorageStatsScans};
use crate::Client;

/// What a scan that finds another one running is answered, with status 503.
pub const STORAGE_SCAN_RUNNING: &str = "a storage statistics scan is already running";

/// The version of the node, with Go's compatibility metadata.
pub fn version() -> defra_version::VersionInfo {
    defra_version::VersionInfo::new()
}

/// The GraphQL schema of the node's collections as text. A failure to read it
/// is logged and answered without its cause.
pub async fn schema(executor: &dyn QueryExecutor) -> Served<String> {
    executor.schema().await.map_err(|error| {
        tracing::error!(%error, "Schema retrieval failed");
        ErrorAnswer::new(AnswerKind::Internal, "Failed to retrieve schema")
    })
}

/// The options the node was started with, as the host sanitized them.
pub fn node_options(options: Option<&Arc<Map<String, Value>>>) -> Served<Map<String, Value>> {
    options
        .map(|options| Map::clone(options))
        .ok_or_else(|| ErrorAnswer::new(AnswerKind::NotFound, "node options not available"))
}

/// Go's `GetNodeIdentity`: the DID the node signs with and its public key,
/// or nothing when it has none.
pub fn node_identity(did: Option<&str>) -> Option<NodeIdentityAnswer> {
    let did = did?;
    let public_key = public_key_for_did(did).or_else(|| {
        defra_core::signing::get_identity(did).map(|identity| identity.public_key_hex.clone())
    });
    Some(NodeIdentityAnswer {
        public_key,
        did: Some(did.to_owned()),
    })
}

fn public_key_for_did(did: &str) -> Option<String> {
    crypto::parse_did_key(did)
        .ok()
        .and_then(|(key_type, bytes)| crypto::public_key_from_bytes(key_type, &bytes).ok())
        .map(|public_key| hex::encode(public_key.raw()))
}

/// The statistics of the node's storage, scanned in the one slot the node
/// has: a scan that finds it taken is refused with status 503 and costs
/// nothing.
pub async fn storage_stats(scans: &StorageStatsScans, versions: bool) -> Served<StorageStats> {
    let scanned = scans
        .try_scan(versions)
        .await
        .ok_or_else(|| ErrorAnswer::new(AnswerKind::ServiceUnavailable, STORAGE_SCAN_RUNNING))?;
    scanned.map_err(|error| {
        tracing::error!(%error, "storage statistics scan failed");
        ErrorAnswer::new(AnswerKind::Internal, "storage statistics scan failed")
    })
}

/// The key type `name` names; secp256k1 when it names none.
pub fn key_type(name: Option<&str>) -> Served<crypto::KeyType> {
    match name.unwrap_or("secp256k1") {
        "ed25519" => Ok(crypto::KeyType::Ed25519),
        "secp256k1" => Ok(crypto::KeyType::Secp256k1),
        "secp256r1" => Ok(crypto::KeyType::Secp256r1),
        "mldsa65" => Ok(crypto::KeyType::MlDsa65),
        other => Err(ErrorAnswer::of_message(format!(
            "unsupported key type: {other}"
        ))),
    }
}

/// The canonical block `cid` names and its signature, after document access
/// control authorized the caller. The client must still verify both CIDs and
/// the signature itself.
pub async fn signed_block(
    client: &dyn Client,
    context: &RequestContext,
    cid: &str,
) -> Served<SignedBlockAnswer> {
    let (block, signature) = client
        .signed_block_bytes(context, cid)
        .await
        .map_err(answer)?;
    let encoder = base64::engine::general_purpose::STANDARD;
    Ok(SignedBlockAnswer {
        cid: cid.to_owned(),
        block: encoder.encode(block),
        signature: encoder.encode(signature),
    })
}

/// Verifies the signature of block `cid` against `public_key` of the type
/// `key_type` names. The type is read before the block is.
pub async fn verify_block_signature(
    client: &dyn Client,
    context: &RequestContext,
    cid: &str,
    public_key: &str,
    key_type_name: Option<&str>,
) -> Served<()> {
    let key_type = key_type(key_type_name)?;
    client
        .verify_block_signature(context, cid, public_key, key_type)
        .await
        .map_err(answer)
}

/// Verifies a batch signature against the CIDs it covers.
pub fn verify_batch(body: BatchVerifyBody) -> Served<()> {
    let cids = body
        .cids
        .iter()
        .map(|cid| cid.parse::<cid::Cid>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            ErrorAnswer::new(AnswerKind::BadRequest, format!("invalid CID: {error}"))
        })?;
    let signature = crypto::batch::BatchSignature {
        sig_type: body.sig_type,
        identity: body.identity,
        value: body.value,
        merkle_root: body.merkle_root,
        cid_count: body.cid_count,
    };
    let valid = crypto::batch::verify_batch_signature(&signature, &cids).map_err(|error| {
        ErrorAnswer::new(
            AnswerKind::Internal,
            format!("batch verify failed: {error}"),
        )
    })?;
    match valid {
        true => Ok(()),
        false => Err(ErrorAnswer::new(
            AnswerKind::BadRequest,
            "batch signature verification failed",
        )),
    }
}

/// Every key of the store as the dump lists it, for a caller with
/// `read-document` access on a node in development mode.
pub async fn dump(client: &dyn Client, context: &RequestContext) -> Served<Vec<String>> {
    client.print_dump(context).await.map_err(answer)
}

/// The node's answer to a purge: it records the request and returns at once;
/// the embedding application wipes the store and restarts the node once the
/// node has stopped serving, outside the request.
pub trait PurgeOperations: defra_core::thread_bounds::MaybeSendSync {
    /// Asks for one purge. A repeat while one is pending is accepted and
    /// changes nothing.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "a refusal the purge operation turns into its answer"
        )
    )]
    fn request_purge(&self) -> Result<(), PurgeRefusal>;

    /// Whether the node runs in development mode, which a purge needs
    /// however it is asked for: the operation asks the node's own option, and
    /// reads no setting of its own.
    fn development(&self) -> bool;
}

/// Why a node refused a purge, before anything stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PurgeRefusal {
    /// The node is not in development mode (403), Go's text.
    #[error("operation not permitted whilst development mode is disabled. Operation: Purge")]
    DevelopmentMode,
    /// The node has no purge handler to wipe and restart it (501).
    #[error(
        "purge needs the embedding application to wipe the store and restart the node: \
         register a purge handler (NodeBuilder::with_purge_handler)"
    )]
    NoHandler,
}

impl From<PurgeRefusal> for ErrorAnswer {
    fn from(refusal: PurgeRefusal) -> Self {
        let kind = match refusal {
            PurgeRefusal::DevelopmentMode => AnswerKind::Forbidden,
            PurgeRefusal::NoHandler => AnswerKind::NotImplemented,
        };
        ErrorAnswer::new(kind, refusal.to_string())
    }
}

/// Asks the embedding application to wipe the store and restart the node, as
/// Go's `PurgeAndRestart` does, once the caller's `update-document` access was
/// decided. The refusals come in this order: the node's development mode (403),
/// collection management (503), a purge handler (501).
///
/// The node's own option decides development mode, whatever the surface's
/// settings: a surface without a gate has no node to say it runs in it.
pub fn purge(purge: Option<&dyn PurgeOperations>, collection_management: bool) -> Served<()> {
    if !purge.is_some_and(|purge| purge.development()) {
        return Err(PurgeRefusal::DevelopmentMode.into());
    }
    if !collection_management {
        return Err(ErrorAnswer::new(
            AnswerKind::ServiceUnavailable,
            COLLECTION_MANAGEMENT_OFF,
        ));
    }
    purge
        .ok_or(PurgeRefusal::NoHandler)
        .and_then(|purge| purge.request_purge())
        .map_err(ErrorAnswer::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CID: &str = "bafyreigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";

    fn batch(cids: &[&str]) -> BatchVerifyBody {
        BatchVerifyBody {
            sig_type: "EdDSA".into(),
            identity: "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a".into(),
            value: vec![0; 64],
            merkle_root: vec![0; 32],
            cid_count: cids.len(),
            cids: cids.iter().map(|cid| (*cid).to_owned()).collect(),
        }
    }

    /// A batch that cannot be verified is refused as over HTTP: a CID that is
    /// not one and a signature over other CIDs are the caller's (400), a batch
    /// that names none is not a batch the node can check (500).
    #[test]
    fn a_batch_that_does_not_verify_is_refused_with_its_status() {
        let refused = verify_batch(batch(&["not a cid"])).unwrap_err();
        assert_eq!(refused.kind, AnswerKind::BadRequest);
        assert!(refused.message.starts_with("invalid CID: "), "{refused:?}");

        let refused = verify_batch(batch(&[CID])).unwrap_err();
        assert_eq!(refused.kind, AnswerKind::BadRequest);
        assert_eq!(refused.message, "batch signature verification failed");

        let refused = verify_batch(batch(&[])).unwrap_err();
        assert_eq!(refused.kind, AnswerKind::Internal);
        assert!(
            refused.message.starts_with("batch verify failed: "),
            "{refused:?}"
        );
    }

    #[test]
    fn a_key_type_that_is_not_one_is_refused_and_none_is_secp256k1() {
        for (name, expected) in [
            (None, crypto::KeyType::Secp256k1),
            (Some("secp256k1"), crypto::KeyType::Secp256k1),
            (Some("ed25519"), crypto::KeyType::Ed25519),
            (Some("secp256r1"), crypto::KeyType::Secp256r1),
            (Some("mldsa65"), crypto::KeyType::MlDsa65),
        ] {
            assert_eq!(key_type(name).unwrap(), expected, "{name:?}");
        }
        let refused = key_type(Some("rsa")).unwrap_err();
        assert_eq!(refused.kind, AnswerKind::BadRequest);
        assert_eq!(refused.message, "unsupported key type: rsa");
    }

    /// A schema that cannot be read is answered without its cause.
    #[test]
    fn a_schema_that_cannot_be_read_is_answered_without_its_cause() {
        use query::executor::{QueryRequest, QueryResponse};
        use query::TransactionHandle;

        struct Failing;

        #[async_trait::async_trait]
        impl QueryExecutor for Failing {
            fn abandon_txn(&self, _: &RequestContext, _: &TransactionHandle) {
                unimplemented!()
            }

            async fn execute(&self, _: QueryRequest) -> QueryResponse {
                unimplemented!()
            }

            async fn execute_in_txn(
                &self,
                _: QueryRequest,
                _: &TransactionHandle,
            ) -> QueryResponse {
                unimplemented!()
            }

            async fn begin_txn(&self, _: bool) -> query::Result<TransactionHandle> {
                unimplemented!()
            }

            async fn commit_txn(&self, _: &TransactionHandle) -> query::Result<()> {
                unimplemented!()
            }

            async fn discard_txn(&self, _: &TransactionHandle) -> query::Result<()> {
                unimplemented!()
            }

            async fn schema(&self) -> query::Result<String> {
                Err(query::QueryError::Execution("secret cause".into()))
            }
        }

        let refused = workers::block_on(schema(&Failing)).unwrap().unwrap_err();
        assert_eq!(refused.kind, AnswerKind::Internal);
        assert_eq!(refused.message, "Failed to retrieve schema");
    }

    #[test]
    fn the_node_identity_is_none_without_a_did_and_has_no_key_for_one_that_is_not_a_key() {
        assert_eq!(node_identity(None), None);
        let told = node_identity(Some("did:key:zNotAKeyAndNeverRegistered")).unwrap();
        assert_eq!(told.public_key, None);
        assert_eq!(
            told.did.as_deref(),
            Some("did:key:zNotAKeyAndNeverRegistered")
        );
    }

    struct Gate(bool);

    impl PurgeOperations for Gate {
        fn request_purge(&self) -> Result<(), PurgeRefusal> {
            Ok(())
        }

        fn development(&self) -> bool {
            self.0
        }
    }

    /// A purge is refused for development mode first, then collection
    /// management, then the lack of a handler.
    #[test]
    fn a_purge_is_refused_for_development_mode_before_collection_management() {
        let outside = purge(Some(&Gate(false)), false).unwrap_err();
        assert_eq!(outside.kind, AnswerKind::Forbidden);
        assert_eq!(
            outside.message,
            "operation not permitted whilst development mode is disabled. Operation: Purge"
        );
        let unmanaged = purge(Some(&Gate(true)), false).unwrap_err();
        assert_eq!(unmanaged.kind, AnswerKind::ServiceUnavailable);
        assert_eq!(unmanaged.message, COLLECTION_MANAGEMENT_OFF);
        assert_eq!(purge(Some(&Gate(true)), true), Ok(()));
        assert_eq!(
            purge(None, true).unwrap_err().kind,
            AnswerKind::Forbidden,
            "a gate is the node's word that it runs in development mode"
        );
    }
}
