//! Opens a subscription or the event stream on a peer.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use defra_pinc::{DefraProtocol, ProtocolSendStream, RESET_BUSY};
use query::executor::QueryRequest;

use super::StreamOperation;
use crate::rpc::client::{is_reset, CallError, RpcClient};
use crate::rpc::frame::{self, Call, Reply, VERSION};

/// One item of an open stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    /// The JSON the peer's HTTP stream sends as the data of a `next` event.
    Data(Vec<u8>),
    /// The subscription lost changes: open it again and read the current
    /// state. Nothing follows.
    Resync,
}

/// A subscription or event stream on a peer. It holds both halves of its
/// stream for as long as it lives, and sends nothing: dropping it ends the
/// subscription, and the peer frees its place.
pub struct RpcSubscription {
    peer: String,
    // Open, never written: the peer ends the stream when this half closes.
    _send: ProtocolSendStream,
    replies: frame::Reader,
    /// The pieces of the next item that arrived.
    pieces: Option<Vec<u8>>,
    over: bool,
}

impl RpcClient {
    /// Opens the GraphQL subscription `request` on the peer. A refusal is
    /// [`CallError::Refused`]; a peer with no place for another stream gives
    /// [`CallError::Busy`].
    pub async fn subscribe(&self, request: QueryRequest) -> Result<RpcSubscription, CallError> {
        self.open_stream(StreamOperation::Subscribe {
            query: request.query,
            operation_name: request.operation_name,
            variables: request.variables,
        })
        .await
    }

    /// Opens the peer's event stream, of the events `event` names or of all.
    pub async fn events(&self, event: Option<String>) -> Result<RpcSubscription, CallError> {
        self.open_stream(StreamOperation::Events { event }).await
    }

    async fn open_stream(&self, operation: StreamOperation) -> Result<RpcSubscription, CallError> {
        let call = Call {
            version: VERSION,
            token: self.token.clone(),
            txn: None,
            operation,
        };
        let body = call.encode().map_err(CallError::NotSent)?;
        let (send, recv) = self
            .transport
            .open_defra_stream(
                &self.peer,
                self.addrs.clone(),
                DefraProtocol::RpcStream,
                body,
            )
            .await
            .map_err(|error| match error {
                error if is_reset(&error, RESET_BUSY) => self.busy(),
                error => self.no_answer(error, None),
            })?;
        let mut replies = frame::Reader::new(recv);
        match replies.read().await {
            Ok(Reply::Ready) => Ok(RpcSubscription {
                peer: self.peer.to_string(),
                _send: send,
                replies,
                pieces: None,
                over: false,
            }),
            Ok(Reply::Error(failure)) => Err(CallError::Refused(failure)),
            Ok(_) => Err(self.no_answer("a malformed message", None)),
            Err(error) => Err(self.lost(error, false)),
        }
    }
}

impl RpcSubscription {
    /// The next item, or `None` once the peer said the stream is complete. A
    /// failure of the peer is an error once and ends the stream; a stream cut
    /// before its `Complete` is an error, never a normal end. A call that is
    /// dropped before it is done, in a timeout or a `select`, loses nothing.
    pub async fn next(&mut self) -> Option<Result<Item, CallError>> {
        if self.over {
            return None;
        }
        let item = self.read().await;
        if !matches!(item, Some(Ok(_))) {
            self.over = true;
        }
        item
    }

    async fn read(&mut self) -> Option<Result<Item, CallError>> {
        loop {
            let reply = match self.replies.read().await {
                Ok(reply) => reply,
                Err(error) => return Some(Err(self.cut(error))),
            };
            let chunked = self.pieces.is_some();
            match reply {
                Reply::Data(body) if !chunked => return Some(Ok(Item::Data(body.into_vec()))),
                Reply::Chunk(chunk) => {
                    let pieces = self.pieces.get_or_insert_default();
                    pieces.extend_from_slice(&chunk);
                }
                Reply::End if chunked => {
                    return self.pieces.take().map(|item| Ok(Item::Data(item)));
                }
                Reply::ResyncRequired if !chunked => return Some(Ok(Item::Resync)),
                Reply::Complete if !chunked => return None,
                Reply::Error(failure) if !chunked => return Some(Err(CallError::Refused(failure))),
                _ => return Some(Err(self.cut("a malformed message"))),
            }
        }
    }

    fn cut(&self, reason: impl std::fmt::Display) -> CallError {
        CallError::NoAnswer {
            peer: self.peer.clone(),
            reason: reason.to_string(),
            outcome: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use defra_pinc::{DefraRegistration, InboundStream, StreamHandler};
    use futures::FutureExt;
    use p2p::P2PTransport;
    use serde_bytes::ByteBuf;

    use super::*;
    use crate::rpc::client::tests::endpoint;

    /// Sends one item in two pieces, a byte for each read that was dropped.
    struct Slowly(Arc<p2p::rt::Semaphore>);

    #[async_trait::async_trait]
    impl StreamHandler for Slowly {
        async fn handle(&self, stream: &mut InboundStream) {
            frame::write(&mut stream.send, &Reply::Ready).await.unwrap();
            for reply in [
                Reply::Chunk(ByteBuf::from(b"first,".to_vec())),
                Reply::Chunk(ByteBuf::from(b"second".to_vec())),
                Reply::End,
                Reply::Complete,
            ] {
                let body = frame::encode(&reply).unwrap();
                let length = (body.len() as u32).to_be_bytes();
                for byte in length.into_iter().chain(body) {
                    self.0.acquire().await.unwrap().forget();
                    stream.send.write_vec(vec![byte]).await.unwrap();
                }
            }
            stream.send.finish().await.unwrap();
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
    fn a_read_that_is_dropped_halfway_loses_nothing() {
        let run = edge::testing::edge().block_on(async {
            let dropped = Arc::new(p2p::rt::Semaphore::new(0));
            let target = endpoint(vec![DefraRegistration {
                protocol: DefraProtocol::RpcStream,
                deadline: Duration::from_secs(30),
                handler: Arc::new(Slowly(dropped.clone())),
            }])
            .await;
            let addrs = target.listen_addresses().await.unwrap();
            let peer = target.local_peer_id().clone();
            let client = RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None);
            let mut stream = client.events(None).await.unwrap();
            let edge = edge::testing::edge();
            let mut next = async || loop {
                if let Some(item) = stream.next().now_or_never() {
                    break item;
                }
                dropped.add_permits(1);
                edge.sleep(Duration::from_micros(50)).await;
            };
            let read = async { (next().await, next().await) };
            let (item, end) = p2p::rt::time::timeout(Duration::from_secs(20), read)
                .await
                .expect("the item arrives");
            assert_eq!(item.unwrap().unwrap(), Item::Data(b"first,second".to_vec()));
            assert!(end.is_none(), "{end:?}");
        });
        run.unwrap();
    }
}
