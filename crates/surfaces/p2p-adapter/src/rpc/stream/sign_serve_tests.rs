use std::sync::atomic::{AtomicBool, Ordering};
use std::task::Poll;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use crypto::PrivateKey as _;
use db::stream::signing::session_lifetime;
use defra_pinc::{DefraProtocol, DefraRegistration, InboundStream, StreamHandler};
use p2p::transport::PeerId;
use p2p::P2PTransport;
use regolith::sync::Event;

use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::places::PeerPlaces;
use crate::rpc::stream::writing::stall;

fn seen_with_a_wave_open() -> Seen {
    let seen = Seen::default();
    seen.note_wave(1, 1);
    seen
}

/// The cut for a session that ran out of time with the token good for `left`
/// more seconds, at a moment the Unix epoch says is 1000 seconds in.
fn cut_by_time(left: u64) -> Failure {
    let now = Duration::from_secs(1000);
    let expiration = 1000 + left;
    let lifetime = session_lifetime(now, expiration).expect("the token is good");
    let far = u64::MAX;
    cut(&Ended::Time, &seen_with_a_wave_open(), far, lifetime)
        .expect("a caller still there is told")
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_is_capped_when_its_limit_and_not_its_token_is_what_ends_it() {
    let at = |left: u64| cut_by_time(left).status;
    assert_eq!(at(3600), 408, "a long token is cut by the session's limit");
    assert_eq!(at(SESSION_TIMEOUT.as_secs()), 408);
    assert_eq!(
        at(SESSION_TIMEOUT.as_secs() - 1),
        403,
        "the token ends first"
    );
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_that_reached_its_limit_says_so_with_408_and_that_nothing_was_written() {
    let failure = cut_by_time(3600);
    assert_eq!(failure.status, 408);
    assert_eq!(
        failure.message,
        "the client signing session reached its time limit of 90 seconds"
    );
    // A wave was open and unanswered, so the mutation could not commit.
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_that_met_its_tokens_end_says_the_token_expired() {
    let failure = cut_by_time(30);
    assert_eq!(
        (failure.status, failure.message.as_str()),
        (403, TOKEN_EXPIRED)
    );
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_node_that_stops_cuts_a_session_with_503_and_a_caller_that_left_is_told_nothing() {
    let seen = seen_with_a_wave_open();
    let failure = cut(&Ended::Stopping, &seen, u64::MAX, SESSION_TIMEOUT).expect("told");
    assert_eq!(
        (failure.status, failure.message.as_str()),
        (503, SHUTTING_DOWN)
    );
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
    assert!(cut(
        &Ended::Session(SessionEnd::Closed),
        &seen,
        u64::MAX,
        SESSION_TIMEOUT
    )
    .is_none());
}

/// Takes the peer's only place, stalls the stream and runs a session whose token
/// ends `lives` seconds from now (at once when 0), and says whether the place was
/// free while the refusal that follows, or the result of a mutation that
/// `succeeds`, waited for the peer.
struct Refuses {
    lives: u64,
    succeeds: bool,
    places: Arc<PeerPlaces>,
    peer: PeerId,
    edge: edge::Edge,
    freed: AtomicBool,
    done: Event,
}

#[async_trait]
impl StreamHandler for Refuses {
    async fn handle(&self, stream: &mut InboundStream) {
        let place = self.places.take(&self.peer).expect("a place");
        stall(&mut stream.send).await;
        let key = hex::encode(crypto::generate_ed25519().unwrap().public_key().raw());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let terms = Terms {
            caller: identity::Did::new(
                crypto::public_key_from_string(crypto::KeyType::Ed25519, &key)
                    .unwrap()
                    .did()
                    .unwrap(),
            )
            .unwrap(),
            expiration: match self.lives {
                0 => 0,
                lives => now.as_secs() + lives,
            },
            start: SessionStart {
                query: r#"mutation { add_User(input: {name: "Ann"}) { _docID } }"#.to_owned(),
                operation_name: None,
                variables: None,
                txn_id: None,
                public_key_hex: key,
            },
            limits: QueryLimits::default(),
        };
        let succeeds = self.succeeds;
        let never = move |_: QueryRequest, _: SigningConfig, _: Option<TransactionHandle>| async move {
            match succeeds {
                true => QueryResponse::success(serde_json::json!({"add_User": []})),
                false => std::future::pending::<QueryResponse>().await,
            }
        };
        let mut driving = pin!(drive(
            &self.edge,
            &mut stream.send,
            &mut stream.recv,
            terms,
            never,
            Some(place),
        ));
        // Whenever the session waits, the place is free or it is not: a refusal
        // that waits for the peer while the place is held ends the wait here.
        let freed = std::future::poll_fn(|cx| match driving.as_mut().poll(cx) {
            Poll::Ready(_) => Poll::Ready(false),
            Poll::Pending => match self.places.take(&self.peer) {
                Some(_) => Poll::Ready(true),
                None => Poll::Pending,
            },
        });
        let freed = p2p::rt::time::timeout(Duration::from_secs(5), freed).await;
        self.freed.store(freed == Ok(true), Ordering::SeqCst);
        self.done.set();
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_gives_its_place_back_before_it_writes_to_a_peer_that_reads_nothing() {
    for (lives, succeeds) in [(0, false), (1, false), (1, true)] {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let wait = Duration::from_secs(20);
            let refuses = Arc::new(Refuses {
                lives,
                succeeds,
                places: Arc::new(PeerPlaces::new(1, 8)),
                peer: PeerId::new("caller".to_string()),
                edge: edge::testing::edge(),
                freed: AtomicBool::new(false),
                done: Event::new(),
            });
            let target = endpoint(vec![DefraRegistration::new(
                DefraProtocol::RpcStream,
                wait,
                Arc::clone(&refuses) as Arc<dyn StreamHandler>,
            )])
            .await;
            let addrs = target.listen_addresses().await.unwrap();
            let target_id = target.local_peer_id().clone();
            let caller = endpoint(Vec::new()).await;
            let _kept = caller
                .open_defra_stream(&target_id, addrs, DefraProtocol::RpcStream, Vec::new())
                .await
                .unwrap();
            p2p::rt::time::timeout(wait, refuses.done.wait())
                .await
                .expect("the target refuses");
            let held = !refuses.freed.load(Ordering::SeqCst);
            assert!(
                !held,
                "the place was held, session lasting {lives} s, succeeding: {succeeds}"
            );
        })
        .unwrap();
    }
}
