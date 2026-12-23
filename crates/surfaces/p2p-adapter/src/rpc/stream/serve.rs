//! Serves the streams peers open for subscriptions and the event stream.

use std::pin::pin;

use async_trait::async_trait;
use db::stream::delivery::{self, DeliveryFrame};
use defra_core::{RequestContext, P2P_API_REFUSED};
use defra_pinc::{InboundStream, ProtocolSendStream, StreamHandler};
use futures::future::{select, Either};
use futures::{Stream, StreamExt};
use p2p::transport::PeerId;
use regolith::sync::OnceCell;
use serde::Serialize;
use serde_bytes::ByteBuf;

use super::ending::{ends, TOKEN_EXPIRED};
use super::open::Opened;
use super::WRITE_LIMIT;
use crate::rpc::dispatch::{refused, RpcService};
use crate::rpc::frame::{self, Failure, FrameError, Reply, CHUNK};
use crate::rpc::serve::{write_result, RpcSlot, SHUTTING_DOWN};

/// Why a stream ended before its `Complete` was sent.
#[derive(Debug, thiserror::Error)]
enum Dropped {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("the peer took nothing for {WRITE_LIMIT:?}")]
    TooSlow,
    #[error("the delivery ended without completing")]
    Cut,
}

pub(crate) struct Streams(pub(crate) RpcSlot);

#[async_trait]
impl StreamHandler for Streams {
    async fn handle(&self, stream: &mut InboundStream) {
        let admitted = match self.0.admit() {
            Ok(admitted) => admitted,
            Err(refusal) => {
                stream.request.release();
                let _ = write_result(&mut stream.send, Err(refusal)).await;
                return;
            }
        };
        let (edge, service) = (admitted.edge, &admitted.service);
        let InboundStream {
            peer,
            request,
            send,
            recv,
            ..
        } = stream;
        // Whatever the caller sends, or closing its side, ends the stream: it
        // sends nothing while it listens.
        let leaving = pin!(recv.read_chunk());
        let serving = pin!(serve(service, edge, peer, request, send));
        let streaming = async {
            match select(serving, leaving).await {
                Either::Left((Ok(()), _)) => {}
                Either::Left((Err(error), _)) => {
                    tracing::debug!(peer_id = %peer, %error, "a P2P RPC stream was dropped");
                }
                Either::Right(_) => {
                    tracing::debug!(peer_id = %peer, "the caller of a P2P RPC stream left");
                }
            };
        };
        self.0.unless_stopped(streaming).await;
    }
}

async fn serve(
    service: &RpcService,
    edge: &edge::Edge,
    peer: &PeerId,
    request: &mut defra_pinc::ProtocolRequest,
    send: &mut ProtocolSendStream,
) -> Result<(), Dropped> {
    // Listening comes before the first look at node access control.
    let watch = service.database.nac_watch();
    let first = watch.as_ref().map(db::nac::NacWatch::listener);
    let opened = service.open_stream(peer, request).await;
    request.release();
    let opened = match opened {
        Ok(opened) => opened,
        Err(failure) => return refuse(edge, send, failure).await,
    };
    let reason = OnceCell::new();
    let context = opened.context().clone();
    let closing = async {
        if let Some(failure) = ends(
            edge,
            &context,
            watch.as_ref(),
            first,
            service.database.options().development,
        )
        .await
        {
            let _ = reason.set(failure);
        }
    };
    match opened {
        Opened::Graphql {
            subscription,
            request,
            queries,
        } => {
            let frames = delivery::graphql(subscription, request, closing, queries);
            deliver(edge, send, frames, &context, &reason, |response| {
                let errors = response.errors.iter().map(|error| &error.message);
                errors.cloned().collect()
            })
            .await
        }
        Opened::Events {
            subscription,
            visibility,
        } => {
            let frames = delivery::events(subscription, closing, visibility);
            deliver(edge, send, frames, &context, &reason, |_| Vec::new()).await
        }
    }
}

/// What the stream ends with when `errors` came because its caller may no
/// longer be served: a query may meet that before the wait for it does. An
/// expired token is known by its time, whatever text a query gives it.
fn ends_stream(errors: &[String], context: &RequestContext) -> Option<Failure> {
    if errors.iter().any(|error| error == P2P_API_REFUSED) {
        return Some(refused(P2P_API_REFUSED.to_owned()));
    }
    let expired = !errors.is_empty() && !context.authorization_valid_now();
    expired.then(|| Failure::new(403, TOKEN_EXPIRED))
}

/// A refusal at open: one error, and the stream is over.
async fn refuse(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    failure: Failure,
) -> Result<(), Dropped> {
    write(edge, send, &Reply::Error(failure)).await?;
    finish(edge, send).await
}

/// The texts of the errors an item of a subscription holds.
trait ItemErrors<Item>: Fn(&Item) -> Vec<String> {}

impl<Texts, Item> ItemErrors<Item> for Texts where Texts: Fn(&Item) -> Vec<String> {}

/// Sends `frames` as replies, ending with `Complete`; `errors` are the texts of
/// an item's errors. An error before `Ready` refuses the open, and so does an
/// end, with its reason or that the node stops.
async fn deliver<S, T>(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    frames: S,
    context: &RequestContext,
    reason: &OnceCell<Failure>,
    errors: impl ItemErrors<T>,
) -> Result<(), Dropped>
where
    S: Stream<Item = DeliveryFrame<T>>,
    T: Serialize,
{
    let mut frames = pin!(frames);
    let mut open = false;
    while let Some(frame) = frames.next().await {
        match frame {
            DeliveryFrame::Ready => {
                open = true;
                write(edge, send, &Reply::Ready).await?;
            }
            DeliveryFrame::Data(item) | DeliveryFrame::Error(item) => {
                let mut errors = errors(&item);
                if !open {
                    if let Some(failure) = ends_stream(&errors, context) {
                        return refuse(edge, send, failure).await;
                    }
                    let text = match errors.is_empty() {
                        true => "the subscription is refused".to_owned(),
                        false => errors.swap_remove(0),
                    };
                    return refuse(edge, send, refused(text)).await;
                }
                if let Some(failure) = ends_stream(&errors, context) {
                    write(edge, send, &Reply::Error(failure)).await?;
                    write(edge, send, &Reply::Complete).await?;
                    return finish(edge, send).await;
                }
                write_item(edge, send, &item).await?;
            }
            DeliveryFrame::ResyncRequired => write(edge, send, &Reply::ResyncRequired).await?,
            DeliveryFrame::Complete if !open => {
                let stops = || Failure::new(503, SHUTTING_DOWN);
                return refuse(edge, send, reason.get().cloned().unwrap_or_else(stops)).await;
            }
            DeliveryFrame::Complete => {
                if let Some(failure) = reason.get() {
                    write(edge, send, &Reply::Error(failure.clone())).await?;
                }
                write(edge, send, &Reply::Complete).await?;
                return finish(edge, send).await;
            }
        }
    }
    Err(Dropped::Cut)
}

/// One item as `Data`, or, past [`CHUNK`], as `Chunk`s and an `End`, which
/// together are one item.
async fn write_item<T>(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    item: &T,
) -> Result<(), Dropped>
where
    T: Serialize,
{
    let body = serde_json::to_vec(item)
        .map_err(|error| FrameError::Codec(defra_core::Error::Serialization(error.to_string())))?;
    if body.len() <= CHUNK {
        return write(edge, send, &Reply::Data(ByteBuf::from(body))).await;
    }
    for chunk in body.chunks(CHUNK) {
        write(edge, send, &Reply::Chunk(ByteBuf::from(chunk))).await?;
    }
    write(edge, send, &Reply::End).await
}

/// One frame, within [`WRITE_LIMIT`].
async fn write(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    reply: &Reply,
) -> Result<(), Dropped> {
    match edge.timeout(WRITE_LIMIT, frame::write(send, reply)).await {
        Ok(written) => Ok(written?),
        Err(_) => Err(Dropped::TooSlow),
    }
}

async fn finish(edge: &edge::Edge, send: &mut ProtocolSendStream) -> Result<(), Dropped> {
    match edge.timeout(WRITE_LIMIT, send.finish()).await {
        Ok(finished) => Ok(finished.map_err(FrameError::from)?),
        Err(_) => Err(Dropped::TooSlow),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use db::stream::delivery::DeliveryQuery;
    use defra_pinc::{DefraProtocol, DefraRegistration};
    use futures::stream;
    use p2p::P2PTransport;
    use query::QueryRequest;

    use super::*;
    use crate::rpc::client::tests::endpoint;
    use crate::rpc::stream::client::Item;
    use crate::rpc::stream::peer::PeerQueries;
    use crate::rpc::{CallError, RpcClient, RpcSubscription};

    /// Delivers one item larger than a piece, then a loss. For the event
    /// `stopping` or `revoked` it ends before it is open, without a reason or
    /// with one. For `expired` a query of the open stream meets the token's
    /// end, for `expiring` one before it is open.
    struct Delivers;

    /// What a stream's own query answers in `context`, whose token has expired.
    async fn answered_expired(context: &RequestContext) -> String {
        let store = storage::RegolithStore::in_memory().unwrap();
        let database = Arc::new(db::DB::open_from_arc(Arc::new(store)).await.unwrap());
        let fetcher = db::AutoCommitFetcher::new(database);
        let queries = PeerQueries {
            executor: Arc::new(query::QueryRunner::new(fetcher, Vec::new())),
        };
        let mut request = QueryRequest::new("{ __typename }");
        request.context = context.clone();
        let mut response = queries.run(request).await;
        response.errors.swap_remove(0).message
    }

    fn large() -> String {
        "x".repeat(2 * CHUNK + CHUNK / 2)
    }

    #[async_trait]
    impl StreamHandler for Delivers {
        async fn handle(&self, stream: &mut InboundStream) {
            let asks = |event: &str| {
                let mut parts = stream.request.windows(event.len());
                parts.any(|part| part == event.as_bytes())
            };
            let reason = OnceCell::new();
            if asks("revoked") {
                let _ = reason.set(refused(P2P_API_REFUSED.to_owned()));
            }
            let mut context = RequestContext::default();
            let mut meets = Vec::new();
            if asks("expir") {
                context = context.with_authorization_expiration(Some(1));
                let mut error = answered_expired(&context).await;
                if asks("expired") {
                    meets.push(DeliveryFrame::Ready);
                    // The words of a run that notices it.
                    error = query::QueryError::permission_denied(error).to_string();
                }
                meets.extend([DeliveryFrame::Error(error), DeliveryFrame::Complete]);
            }
            let frames = match asks("stopping") || asks("revoked") {
                true => vec![DeliveryFrame::Complete],
                false if !meets.is_empty() => meets,
                false => vec![
                    DeliveryFrame::Ready,
                    DeliveryFrame::Data(large()),
                    DeliveryFrame::ResyncRequired,
                    DeliveryFrame::Complete,
                ],
            };
            let edge = edge::testing::edge();
            deliver(
                &edge,
                &mut stream.send,
                stream::iter(frames),
                &context,
                &reason,
                |item: &String| vec![item.clone()],
            )
            .await
            .unwrap();
        }
    }

    async fn opened(event: Option<&str>) -> Result<RpcSubscription, CallError> {
        let target = endpoint(vec![DefraRegistration {
            protocol: DefraProtocol::RpcStream,
            deadline: Duration::from_secs(30),
            handler: Arc::new(Delivers),
        }])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let peer = target.local_peer_id().clone();
        let client = RpcClient::new(endpoint(Vec::new()).await, peer, addrs, None);
        client.events(event.map(str::to_owned)).await
    }

    fn within<T>(future: impl std::future::Future<Output = T>) -> T {
        let edge = edge::testing::edge();
        edge.block_on(p2p::rt::time::timeout(Duration::from_secs(20), future))
            .unwrap()
            .expect("the stream moves on")
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
    fn a_large_item_arrives_whole_and_a_loss_is_said_before_the_end() {
        within(async {
            let mut stream = opened(None).await.unwrap();
            let item = stream.next().await.unwrap().unwrap();
            assert_eq!(item, Item::Data(serde_json::to_vec(&large()).unwrap()));
            assert_eq!(stream.next().await.unwrap().unwrap(), Item::Resync);
            assert!(stream.next().await.is_none());
        });
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription")]
    fn a_node_that_stops_before_a_stream_is_open_refuses_it() {
        within(async {
            match opened(Some("stopping")).await.err() {
                Some(CallError::Refused(failure)) => {
                    assert_eq!(failure, Failure::new(503, SHUTTING_DOWN));
                }
                other => panic!("answered {other:?}"),
            }
        });
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
    fn a_stream_that_ends_before_it_is_open_is_refused_with_its_reason() {
        within(async {
            match opened(Some("revoked")).await.err() {
                Some(CallError::Refused(failure)) => {
                    assert_eq!(failure, Failure::new(403, P2P_API_REFUSED));
                }
                other => panic!("answered {other:?}"),
            }
        });
    }

    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.subscription.authorization")]
    fn a_query_that_meets_the_tokens_end_ends_the_stream_with_it() {
        within(async {
            let mut stream = opened(Some("expired")).await.unwrap();
            match stream.next().await {
                Some(Err(CallError::Refused(failure))) => {
                    assert_eq!(failure, Failure::new(403, TOKEN_EXPIRED));
                }
                other => panic!("sent {other:?}"),
            }
            assert!(stream.next().await.is_none());
            match opened(Some("expiring")).await.err() {
                Some(CallError::Refused(failure)) => {
                    assert_eq!(failure, Failure::new(403, TOKEN_EXPIRED));
                }
                other => panic!("answered {other:?}"),
            }
        });
    }
}
