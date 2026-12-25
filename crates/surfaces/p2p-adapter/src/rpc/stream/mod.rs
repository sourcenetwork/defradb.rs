//! Subscriptions, the event stream and client signing over P2P, on
//! `/defra/rpc-stream/0.1`.
//!
//! The caller sends a [`Call`](super::frame::Call) of a [`StreamOperation`]. For
//! a subscription or the event stream it keeps its send half open, sending
//! nothing: the serving node ends the stream, and frees its place, as soon as
//! that half closes. The node answers with
//! [`Reply::Ready`](super::frame::Reply::Ready), the items, and
//! [`Reply::Complete`](super::frame::Reply::Complete); a call it refuses gets
//! one [`Reply::Error`](super::frame::Reply::Error) and nothing else.
//! `proofs/tla/P2pRpcSubscription.tla` specifies when a stream ends.
//!
//! A client-signing call is a conversation: the node sends each
//! [`Reply::Wave`](super::frame::Reply::Wave), the caller answers it with
//! [`Ask::Signatures`](super::sign_wire::Ask::Signatures), and the node ends
//! with the result as a call with one answer gets it. The stream is the
//! session, and `proofs/tla/P2pRpcSigning.tla` specifies when it ends.
//!
//! A block backup is a file in pieces. An export sends
//! [`Reply::Chunk`](super::frame::Reply::Chunk)s and
//! [`Reply::End`](super::frame::Reply::End), and its caller keeps its send
//! half open, which is how it says it is still there; an incremental export
//! first reads its caller's parent chain as [`Ask::Chunk`](super::sign_wire::Ask::Chunk)s
//! and [`Ask::End`](super::sign_wire::Ask::End). An import reads the same
//! messages and answers [`Reply::Ok`](super::frame::Reply::Ok) once the
//! backup is recorded. Only the end makes a file whole.
//! `proofs/tla/P2pRpcBackup.tla` specifies when each ends.

mod backup_client;
mod backup_core;
mod backup_pump;
mod backup_serve;
mod backup_wire;
mod client;
mod ending;
mod open;
mod peer;
mod serve;
mod sign_client;
mod sign_serve;
mod sign_slots;
mod sign_transport;
mod writing;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use backup_client::RpcExport;
pub use backup_wire::BackupExportRequest;
pub use client::{Item, RpcSubscription};
pub(super) use serve::Streams;
pub(super) use sign_slots::SigningSlots;

/// How long a reader may take nothing before the stream is dropped: a frame
/// write that waits this long resets the stream.
pub const WRITE_LIMIT: Duration = Duration::from_secs(60);

/// One operation of the node API that answers with a stream of items. A
/// separate type from [`Operation`](super::frame::Operation), so a call with
/// one answer can never carry one of these, nor the other way round.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StreamOperation {
    /// A GraphQL subscription.
    Subscribe {
        query: String,
        #[serde(default)]
        operation_name: Option<String>,
        #[serde(default)]
        variables: Option<serde_json::Value>,
    },
    /// The node's event bus, filtered by event name as over HTTP.
    Events {
        #[serde(default)]
        event: Option<String>,
    },
    /// One write the caller signs itself, block by block: a GraphQL mutation
    /// and the caller's Ed25519 public key, hex-encoded, in the transaction the
    /// call names when it names one.
    ClientSign {
        query: String,
        #[serde(default)]
        operation_name: Option<String>,
        #[serde(default)]
        variables: Option<serde_json::Value>,
        public_key: String,
    },
    /// A block backup of the node, written to the caller as it is made.
    BackupExport(BackupExportRequest),
    /// An incremental block backup: the caller sends the request and its
    /// parent chain first, as the body of the HTTP export, then reads the
    /// backup.
    BackupExportChain,
    /// A block backup the caller sends, restored as it arrives. `length` is
    /// the size it declares, which a node that bounds uploads requires, as
    /// the HTTP import requires a `Content-Length`.
    BackupImport {
        #[serde(default)]
        length: Option<u64>,
    },
}

impl StreamOperation {
    /// Whether the node refusing or losing this operation leaves a write
    /// undecided, or ruled out.
    pub(crate) fn may_write(&self) -> bool {
        matches!(self, Self::ClientSign { .. } | Self::BackupImport { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::frame::{Call, Operation, Reply, VERSION};

    fn call<O>(operation: O) -> Vec<u8>
    where
        O: Serialize,
    {
        Call {
            version: VERSION,
            token: None,
            txn: None,
            operation,
        }
        .encode()
        .unwrap()
    }

    #[test]
    fn a_call_with_one_answer_is_never_a_stream_and_the_other_way_round() {
        let subscribe = call(StreamOperation::Subscribe {
            query: "subscription { Users { name } }".into(),
            operation_name: None,
            variables: None,
        });
        let graphql = call(Operation::Graphql {
            query: "query { __typename }".into(),
            operation_name: None,
            variables: None,
            enable_signing: None,
        });
        assert!(Call::<StreamOperation>::decode(&subscribe).is_ok());
        assert!(Call::<Operation>::decode(&graphql).is_ok());
        for refused in [
            Call::<Operation>::decode(&subscribe).err().unwrap(),
            Call::<StreamOperation>::decode(&graphql).err().unwrap(),
        ] {
            assert_eq!(refused.status, 400);
            assert!(
                refused.message.starts_with("invalid P2P RPC request: "),
                "{refused}"
            );
        }
    }

    /// The replies of a stream are written as `proofs/lean/P2pRpcFrame.lean`
    /// writes them: a kind without a content is its name.
    #[test]
    fn the_replies_of_a_stream_are_written_as_the_proof_writes_them() {
        for (reply, name) in [
            (Reply::Ready, "Ready"),
            (Reply::ResyncRequired, "ResyncRequired"),
            (Reply::Complete, "Complete"),
        ] {
            let written: String =
                defra_core::cbor::from_slice(&defra_core::cbor::to_vec(&reply).unwrap()).unwrap();
            assert_eq!(written, name);
        }
        let data = Reply::Data(serde_bytes::ByteBuf::from(b"{}".to_vec()));
        let read: Reply =
            defra_core::cbor::from_slice(&defra_core::cbor::to_vec(&data).unwrap()).unwrap();
        assert_eq!(read, data);
    }
}
