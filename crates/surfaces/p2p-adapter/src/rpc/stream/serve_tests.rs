use std::sync::Arc;
use std::time::Duration;

use db::stream::delivery::DeliveryQuery;
use defra_pinc::{DefraProtocol, DefraRegistration};
use futures::stream;
use p2p::P2PTransport;
use query::QueryRequest;

use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::frame::CHUNK;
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
