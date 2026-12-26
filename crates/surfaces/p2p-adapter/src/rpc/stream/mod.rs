//! Subscriptions and the event stream over P2P, on `/defra/rpc-stream/0.1`.
//!
//! The caller sends a [`Call`](super::frame::Call) of a [`StreamOperation`] and
//! keeps its send half open, sending nothing: the serving node ends the
//! stream, and frees its place, as soon as that half closes. The node answers
//! with [`Reply::Ready`](super::frame::Reply::Ready), the items, and
//! [`Reply::Complete`](super::frame::Reply::Complete); a call it refuses gets
//! one [`Reply::Error`](super::frame::Reply::Error) and nothing else.
//! `proofs/tla/P2pRpcSubscription.tla` specifies when a stream ends.

mod client;
mod ending;
mod open;
mod peer;
mod serve;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use client::{Item, RpcSubscription};
pub(super) use serve::Streams;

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
