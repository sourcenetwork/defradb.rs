//! A backup's place is free before its end or its refusal is written, so a
//! peer that reads nothing does not hold it while the write waits.

use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use async_trait::async_trait;
use defra_pinc::{DefraProtocol, DefraRegistration, InboundStream, StreamHandler};
use p2p::transport::PeerId;
use p2p::P2PTransport;
use regolith::sync::Event;

use super::backup_pump::{self, Closing, Pieces};
use super::*;
use crate::rpc::client::tests::endpoint;
use crate::rpc::places::PeerPlaces;
use crate::rpc::stream::writing::stall;

const WAIT: Duration = Duration::from_secs(20);

/// Takes the peer's only place, stalls the stream, writes the end of the export
/// or a refusal, and says whether that write waited and whether the place was
/// free while it did.
struct Writes {
    end: bool,
    places: Arc<PeerPlaces>,
    peer: PeerId,
    edge: edge::Edge,
    waited: AtomicBool,
    freed: AtomicBool,
    done: Event,
}

#[async_trait]
impl StreamHandler for Writes {
    async fn handle(&self, stream: &mut InboundStream) {
        let place = self.places.take(&self.peer).expect("a place");
        assert!(self.places.take(&self.peer).is_none());
        stall(&mut stream.send).await;
        let mut writer = Writer {
            edge: &self.edge,
            send: &mut stream.send,
            place: Some(place),
        };
        let mut writing: Pin<Box<dyn Future<Output = Result<(), Dropped>> + Send + '_>> =
            match self.end {
                true => Box::pin(writer.end()),
                false => Box::pin(writer.refuse(Failure::new(503, "refused"))),
            };
        let polled = futures::poll!(writing.as_mut());
        self.waited
            .store(matches!(polled, Poll::Pending), Ordering::SeqCst);
        self.freed
            .store(self.places.take(&self.peer).is_some(), Ordering::SeqCst);
        self.done.set();
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_backup_gives_its_place_back_before_it_writes_to_a_peer_that_reads_nothing() {
    for end in [false, true] {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let peer = PeerId::new("caller".to_string());
            let writes = Arc::new(Writes {
                end,
                places: Arc::new(PeerPlaces::new(1, 8)),
                peer: peer.clone(),
                edge: edge::testing::edge(),
                waited: AtomicBool::new(false),
                freed: AtomicBool::new(false),
                done: Event::new(),
            });
            let target = endpoint(vec![DefraRegistration::new(
                DefraProtocol::RpcStream,
                WAIT,
                Arc::clone(&writes) as Arc<dyn StreamHandler>,
            )])
            .await;
            let addrs = target.listen_addresses().await.unwrap();
            let target_id = target.local_peer_id().clone();
            let caller = endpoint(Vec::new()).await;
            let _kept = caller
                .open_defra_stream(&target_id, addrs, DefraProtocol::RpcStream, Vec::new())
                .await
                .unwrap();
            p2p::rt::time::timeout(WAIT, writes.done.wait())
                .await
                .expect("the target writes");
            assert!(
                writes.waited.load(Ordering::SeqCst),
                "the write waited for the peer"
            );
            assert!(
                writes.freed.load(Ordering::SeqCst),
                "the place was held, end: {end}"
            );
        })
        .unwrap();
    }
}

/// An export that has written a piece and has another to write: the node's
/// pieces, which it holds a place with, and nothing more.
struct OnePiece(bool);

impl Pieces for OnePiece {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        match std::mem::replace(&mut self.0, true) {
            false => Ok(Some(vec![7; 1 << 20])),
            true => std::future::pending().await,
        }
    }
}

/// Takes the peer's only place, stalls the stream, starts to write a frame of
/// an export that cannot finish it, and ends the stream for a reason: the place
/// is free while the frame is still waiting.
struct Ends {
    places: Arc<PeerPlaces>,
    peer: PeerId,
    edge: edge::Edge,
    freed: AtomicBool,
    done: Event,
}

#[async_trait]
impl StreamHandler for Ends {
    async fn handle(&self, stream: &mut InboundStream) {
        let place = self.places.take(&self.peer).expect("a place");
        stall(&mut stream.send).await;
        let ends = Event::new();
        let mut closing: Closing<'_> = Box::pin(async {
            ends.wait().await;
            Some(Failure::new(403, "auth token has expired"))
        });
        let mut out = Writer {
            edge: &self.edge,
            send: &mut stream.send,
            place: None,
        };
        let pieces = Placed::new(OnePiece(false), Some(place));
        let mut exporting = pin!(backup_pump::export(
            pieces,
            &mut out,
            &mut closing,
            std::future::pending::<()>(),
        ));
        let mut said = false;
        let freed = std::future::poll_fn(|cx| match exporting.as_mut().poll(cx) {
            Poll::Ready(_) => Poll::Ready(false),
            Poll::Pending if !said => {
                // The first frame is waiting for the peer: the stream ends now.
                said = true;
                ends.set();
                cx.waker().wake_by_ref();
                Poll::Pending
            }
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
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.places")]
fn a_backup_gives_its_place_back_with_its_pieces_while_a_frame_is_still_waiting() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let ends = Arc::new(Ends {
            places: Arc::new(PeerPlaces::new(1, 8)),
            peer: PeerId::new("caller".to_string()),
            edge: edge::testing::edge(),
            freed: AtomicBool::new(false),
            done: Event::new(),
        });
        let target = endpoint(vec![DefraRegistration::new(
            DefraProtocol::RpcStream,
            WAIT,
            Arc::clone(&ends) as Arc<dyn StreamHandler>,
        )])
        .await;
        let addrs = target.listen_addresses().await.unwrap();
        let target_id = target.local_peer_id().clone();
        let caller = endpoint(Vec::new()).await;
        let _kept = caller
            .open_defra_stream(&target_id, addrs, DefraProtocol::RpcStream, Vec::new())
            .await
            .unwrap();
        p2p::rt::time::timeout(WAIT, ends.done.wait())
            .await
            .expect("the target ends the stream");
        assert!(ends.freed.load(Ordering::SeqCst), "the place was held");
    })
    .unwrap();
}
