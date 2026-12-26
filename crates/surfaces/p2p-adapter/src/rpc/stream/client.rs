//! Opens a subscription or the event stream on a peer.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use defra_pinc::{DefraProtocol, ProtocolSendStream};
use query::executor::QueryRequest;

use super::StreamOperation;
use crate::rpc::assembly::{Pieces, TooLong};
use crate::rpc::client::{CallError, RpcClient};
use crate::rpc::frame::{self, Call, FrameError, Reply, VERSION};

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
    /// Open, never written: the peer ends the stream when its send half
    /// closes. Both are let go when the stream ends or an item is too long,
    /// which resets it, so nothing is held for a subscription that is over.
    streams: Option<(ProtocolSendStream, frame::Reader)>,
    /// The pieces of the next item that arrived.
    pieces: Option<Pieces>,
    /// The most bytes of one item sent in pieces the subscription holds.
    max_answer: usize,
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
            .map_err(|error| self.open_failed(error, false, None))?;
        let mut replies = frame::Reader::new(recv);
        let read = replies.read().await;
        self.opened(send, replies, read)
    }

    /// What the peer's first reply to an opened subscription comes to.
    fn opened(
        &self,
        send: ProtocolSendStream,
        replies: frame::Reader,
        read: Result<Reply, FrameError>,
    ) -> Result<RpcSubscription, CallError> {
        match read {
            Ok(Reply::Ready) => Ok(RpcSubscription {
                peer: self.peer.to_string(),
                streams: Some((send, replies)),
                pieces: None,
                max_answer: self.max_answer,
                over: false,
            }),
            Ok(Reply::Error(failure)) => Err(CallError::Refused(failure)),
            Ok(_) => Err(self.no_answer("a malformed message", None)),
            Err(error) => Err(self.lost_reading(error, false, false, &replies)),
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
            self.streams = None;
            self.pieces = None;
        }
        item
    }

    async fn read(&mut self) -> Option<Result<Item, CallError>> {
        loop {
            let (_, replies) = self.streams.as_mut()?;
            let reply = match replies.read().await {
                Ok(reply) => reply,
                Err(error) => return Some(Err(self.cut(error))),
            };
            let chunked = self.pieces.is_some();
            match reply {
                Reply::Data(body) if !chunked => {
                    return Some(match TooLong::past(self.max_answer, body.len()) {
                        Ok(()) => Ok(Item::Data(body.into_vec())),
                        Err(error) => Err(self.cut(error)),
                    });
                }
                Reply::Chunk(chunk) => {
                    let pieces = self
                        .pieces
                        .get_or_insert_with(|| Pieces::new(self.max_answer));
                    if let Err(error) = pieces.push(&chunk) {
                        return Some(Err(self.cut(error)));
                    }
                }
                Reply::End if chunked => {
                    return self
                        .pieces
                        .take()
                        .map(|item| Ok(Item::Data(item.into_bytes())));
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
            let target = endpoint(vec![DefraRegistration::new(
                DefraProtocol::RpcStream,
                Duration::from_secs(30),
                Arc::new(Slowly(dropped.clone())),
            )])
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

    /// An item past what the caller holds ends the stream at the piece that
    /// passes the bound, naming it, though the peer is still sending; the
    /// bound is of one item, so items that each fit go on arriving.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn a_subscription_item_past_the_callers_bound_ends_the_stream_naming_it() {
        use crate::rpc::client::tests::{chunk, hearing};
        let run = edge::testing::edge().block_on(async {
            let fits = vec![chunk(30), chunk(30), Reply::End];
            let replies = [
                vec![Reply::Ready],
                fits.clone(),
                fits,
                vec![chunk(40), chunk(40)],
            ];
            let client = hearing(DefraProtocol::RpcStream, replies.concat(), 64).await;
            let mut stream = client.events(None).await.unwrap();
            let wait = Duration::from_secs(10);
            for _ in 0..2 {
                let item = p2p::rt::time::timeout(wait, stream.next())
                    .await
                    .expect("an item arrives");
                assert_eq!(item.unwrap().unwrap(), Item::Data(vec![b'x'; 60]));
            }
            let item = p2p::rt::time::timeout(wait, stream.next())
                .await
                .expect("the stream ends at the piece that passes the bound");
            match item {
                Some(Err(CallError::NoAnswer { reason, .. })) => {
                    assert_eq!(reason, "answer is larger than max_answer: 64 bytes")
                }
                other => panic!("{other:?}"),
            }
            assert!(stream.next().await.is_none(), "the stream went on");
        });
        run.unwrap();
    }

    /// A subscription whose peer reset the stream for want of a place, after
    /// part of a message, was not refused for want of one: it says what the
    /// peer already did.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
    fn a_subscription_reset_after_part_of_a_message_is_no_refusal() {
        use crate::rpc::client::refusal_tests::reader_holding;
        use crate::rpc::client::tests::hearing;
        let run = edge::testing::edge().block_on(async {
            let client = hearing(DefraProtocol::RpcStream, Vec::new(), 64).await;
            let busy = || {
                FrameError::Stream(defra_pinc::Error::StreamReset {
                    code: defra_pinc::RESET_BUSY,
                    source: pinc::Error::new(
                        pinc::ErrorKind::Reset(defra_pinc::RESET_BUSY),
                        "reset",
                    ),
                })
            };
            for (bytes, is_busy) in [(&[0, 0, 0, 9][..], false), (&[][..], true)] {
                let (send, _) = client
                    .transport
                    .open_defra_stream(
                        &client.peer,
                        client.addrs.clone(),
                        DefraProtocol::RpcStream,
                        vec![1],
                    )
                    .await
                    .unwrap();
                let replies = reader_holding(bytes).await;
                let error = client.opened(send, replies, Err(busy())).err().unwrap();
                assert_eq!(
                    matches!(error, CallError::Busy { .. }),
                    is_busy,
                    "{error:?}"
                );
            }
        });
        run.unwrap();
    }

    /// Sends the stream open, then pieces without end, and says when its send
    /// half was reset: a caller that gave up on an item has reset the stream.
    struct Floods {
        reset: Arc<regolith::sync::Event>,
    }

    #[async_trait::async_trait]
    impl StreamHandler for Floods {
        async fn handle(&self, stream: &mut InboundStream) {
            frame::write(&mut stream.send, &Reply::Ready).await.unwrap();
            while frame::write(&mut stream.send, &crate::rpc::client::tests::chunk(40))
                .await
                .is_ok()
            {}
            self.reset.set();
        }
    }

    /// An item past the bound is the stream's last: the caller resets the
    /// stream at once, while it still holds the subscription, and an item in one
    /// frame is held to the bound as pieces are.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.message_size.answer")]
    fn an_item_past_the_bound_resets_the_stream_at_once_whether_whole_or_in_pieces() {
        use crate::rpc::client::tests::hearing;
        let run = edge::testing::edge().block_on(async {
            let wait = Duration::from_secs(10);
            let reset = Arc::new(regolith::sync::Event::new());
            let target = endpoint(vec![DefraRegistration::new(
                DefraProtocol::RpcStream,
                wait,
                Arc::new(Floods {
                    reset: Arc::clone(&reset),
                }),
            )])
            .await;
            let addrs = target.listen_addresses().await.unwrap();
            let peer = target.local_peer_id().clone();
            let client =
                RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None).with_max_answer(64);
            let mut stream = client.events(None).await.unwrap();
            let item = p2p::rt::time::timeout(wait, stream.next())
                .await
                .expect("the stream ends at the piece that passes the bound");
            assert!(
                matches!(item, Some(Err(CallError::NoAnswer { .. }))),
                "{item:?}"
            );
            p2p::rt::time::timeout(wait, reset.wait())
                .await
                .expect("the peer is told the stream is reset while the caller holds it");
            assert!(stream.next().await.is_none());

            let whole = vec![
                Reply::Ready,
                Reply::Data(serde_bytes::ByteBuf::from(vec![b'x'; 65])),
            ];
            let mut stream = hearing(DefraProtocol::RpcStream, whole, 64)
                .await
                .events(None)
                .await
                .unwrap();
            match p2p::rt::time::timeout(wait, stream.next()).await.unwrap() {
                Some(Err(CallError::NoAnswer { reason, .. })) => {
                    assert_eq!(reason, "answer is larger than max_answer: 64 bytes")
                }
                other => panic!("{other:?}"),
            }
        });
        run.unwrap();
    }
}
