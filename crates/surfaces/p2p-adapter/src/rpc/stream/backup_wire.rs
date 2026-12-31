//! What the block backup streams carry that no other stream does: an export's
//! request, and the pieces of an upload as the caller writes them.
//! `proofs/lean/P2pRpcFrame.lean` proves an upload that was cut is no whole
//! one, and `proofs/tla/P2pRpcBackup.tla` specifies what ends each stream.

use db::client::serve::ExportRequest;
use serde::{Deserialize, Serialize};

use crate::rpc::frame::CHUNK;

/// The most a caller's message may hold: a piece, and what CBOR writes around it.
pub(super) const UPLOAD_MESSAGE: usize = CHUNK + 64;

/// What an export asks for, as the HTTP export's JSON request does. A field
/// that request does not have is refused: its JSON ignores one, a call does not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupExportRequest {
    /// The collections to export; every collection when empty.
    #[serde(default)]
    pub collections: Vec<String>,
    /// Writes the encryption keys in plaintext.
    #[serde(default)]
    pub include_keys: bool,
    /// Go's export format, which only `car` (or none) serves.
    #[serde(default)]
    pub format: Option<String>,
    /// Go's file to write on the server, which no export serves.
    #[serde(default)]
    pub filepath: Option<String>,
    /// The parent chain of an incremental export, which is sent with it
    /// instead: a call that names parents here is refused.
    #[serde(default)]
    pub parents: Vec<String>,
}

impl From<BackupExportRequest> for ExportRequest {
    fn from(request: BackupExportRequest) -> Self {
        Self {
            collections: request.collections,
            include_keys: request.include_keys,
            format: request.format,
            filepath: request.filepath,
            parents: request.parents,
        }
    }
}

/// An upload's messages as the caller writes them, borrowing the piece: the
/// same bytes [`Ask`](crate::rpc::sign_wire::Ask) has, with no copy of a piece.
#[derive(Serialize)]
pub(super) enum Upload<'a> {
    Chunk(&'a serde_bytes::Bytes),
    End,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::sign_wire::Ask;

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
    fn an_upload_is_written_as_the_proof_writes_it() {
        let piece = [1u8, 2, 3];
        let written = |upload: &Upload| defra_core::cbor::to_vec(upload).unwrap();
        let ask = |ask: &Ask| defra_core::cbor::to_vec(ask).unwrap();
        assert_eq!(
            written(&Upload::Chunk(serde_bytes::Bytes::new(&piece))),
            ask(&Ask::Chunk(serde_bytes::ByteBuf::from(piece.to_vec())))
        );
        assert_eq!(written(&Upload::End), ask(&Ask::End));
        // {"Chunk": h'010203'}, and the text "End".
        let mut chunk = vec![0xa1, 0x65];
        chunk.extend_from_slice(b"Chunk");
        chunk.extend_from_slice(&[0x43, 1, 2, 3]);
        assert_eq!(
            ask(&Ask::Chunk(serde_bytes::ByteBuf::from(piece.to_vec()))),
            chunk
        );
        assert_eq!(ask(&Ask::End), [&[0x63][..], b"End"].concat());
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
    fn an_export_request_with_a_field_the_http_request_lacks_is_refused() {
        let read = |json: serde_json::Value| {
            defra_core::cbor::from_slice::<BackupExportRequest>(
                &defra_core::cbor::to_vec(&json).unwrap(),
            )
        };
        assert!(read(serde_json::json!({})).is_ok());
        assert!(
            read(serde_json::json!({ "collections": ["Users"], "include_keys": true })).is_ok()
        );
        assert!(read(serde_json::json!({ "includeKeys": true })).is_err());
        assert!(read(serde_json::json!({ "signer": "node" })).is_err());
    }
}
