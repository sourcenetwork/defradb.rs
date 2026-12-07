//! A request whose peer stops taking its bytes ends at the node's request
//! write deadline, with the stream reset, instead of waiting on the peer; a
//! slow peer that keeps taking them renews the deadline.
//!
//! The peer is a bare pinc endpoint on a thread of its own that takes the
//! request stream and reads it as each test says.

use std::rc::Rc;
use std::time::Duration;

use super::{loopback, run, seed, TestNode, IO_TIMEOUT};
use crate::addr::{node_id, node_to_peer_id, socket_addrs};
use crate::command::Outbound;
use crate::endpoint::NucleiIo;
use crate::serve::RESET_STALLED;
use crate::services::{self, ALPN_MUX};
use crate::{PincEndpointConfig, PincTransport};
use p2p::rt::mpsc;
use p2p::transport::{P2PTransport, PeerId};

/// Far more than a peer that does not read takes in: its stream window and
/// its receive queue.
const BODY: usize = 8 * 1024 * 1024;

/// How the bare peer reads the request stream.
enum Reader {
    /// None of it until told, then to its end.
    AfterSignal(mpsc::Receiver<()>),
    /// [`SLOW_READ`] bytes every [`SLOW_STEP`], to its end.
    Slowly,
}

/// What the bare peer saw of the request stream.
#[derive(Debug, PartialEq)]
enum Read {
    /// How the stream ended once read: finished (`None`) or with an error.
    Ended(Option<pinc::ErrorKind>),
    /// How many bytes came before the stream finished, or what ended it.
    Took(Result<usize, String>),
}

async fn read_after<H>(mut request: pinc::RecvStream<H>, mut signal: mpsc::Receiver<()>) -> Read
where
    H: pinc::Hosted,
{
    let _: Option<()> = signal.recv().await;
    let mut buf = vec![0; 64 * 1024];
    let ended = p2p::rt::time::timeout(IO_TIMEOUT, async {
        loop {
            match request.read(&mut buf).await {
                Ok(Some(_)) => {}
                Ok(None) => return None,
                Err(error) => return Some(error.kind()),
            }
        }
    })
    .await
    .expect("the request stream stayed open");
    Read::Ended(ended)
}

async fn read_slowly<H>(mut request: pinc::RecvStream<H>) -> Read
where
    H: pinc::Hosted,
{
    let mut buf = vec![0; SLOW_READ];
    let mut read = 0;
    loop {
        p2p::rt::time::sleep(SLOW_STEP).await;
        // One step takes up to SLOW_READ bytes, a read at a time.
        let mut step = 0;
        while step < SLOW_READ {
            match p2p::rt::time::timeout(IO_TIMEOUT, request.read(&mut buf[step..])).await {
                Ok(Ok(Some(count))) => step += count,
                Ok(Ok(None)) => return Read::Took(Ok(read + step)),
                Ok(Err(error)) => return Read::Took(Err(format!("{:?}", error.kind()))),
                Err(_) => return Read::Took(Err("the request stopped coming".to_owned())),
            }
        }
        read += step;
    }
}

/// A bare peer of `node`'s that holds every stream the node opens unread,
/// and reads the request's as `reader` says. Returns the peer's id once it
/// connected, and its task.
async fn bare_peer(
    transport: &PincTransport,
    id: &PeerId,
    reader: Reader,
) -> (PeerId, edge::Task<Read>) {
    let addrs = socket_addrs(&transport.listen_addresses().await.unwrap());
    let target = node_id(id).unwrap();
    let (peer_tx, mut peer_rx) = mpsc::channel(1);
    let peer_seed = seed();
    let bare = edge::testing::edge().spawn_pinned(move || async move {
        let socket = nuclei::Handle::<std::net::UdpSocket>::bind(loopback())
            .await
            .unwrap();
        let local = socket.local_addr().unwrap();
        let ep = pinc::Pinc::builder()
            .seed(&peer_seed)
            .unwrap()
            .alpn(ALPN_MUX)
            .local_addr(local)
            .limits(pinc::Limits {
                connections: 2,
                ..pinc::Limits::default()
            })
            .build_io(NucleiIo {
                socket: Rc::new(socket),
            })
            .unwrap();
        let runner = ep.clone();
        let _run = nuclei::spawn_local(async move {
            let _ = runner.run().await;
        });
        let mut to = pinc::NodeAddr::new(target);
        to.direct = addrs;
        let connection = ep.connect(to, ALPN_MUX).await.unwrap();
        let _ = peer_tx.try_send(node_to_peer_id(&ep.id()));
        let mut held = Vec::new();
        let request = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                let (tag, send, recv) = connection.accept_bi_tagged().await.unwrap();
                if tag == services::STREAM_BRANCHABLE {
                    return recv;
                }
                held.push((send, recv));
            }
        })
        .await
        .expect("the node's request stream never came");
        let read = match reader {
            Reader::AfterSignal(signal) => read_after(request, signal).await,
            Reader::Slowly => read_slowly(request).await,
        };
        ep.close().await;
        read
    });
    let peer = peer_rx.recv().await.expect("the bare peer connected");
    transport
        .poll_until_connected(&peer, IO_TIMEOUT)
        .await
        .unwrap();
    (peer, bare)
}

fn node_with_write_timeout(timeout: Duration) -> PincEndpointConfig {
    let mut config = PincEndpointConfig::new(seed(), loopback());
    config.max_connections = 8;
    config.request_write_timeout = timeout;
    config
}

#[test]
fn a_request_the_peer_stops_taking_ends_at_the_write_deadline() {
    run(async {
        let node = TestNode::with_config(node_with_write_timeout(Duration::from_millis(300))).await;
        let (ended_tx, ended_rx) = mpsc::channel(1);
        // The request's stream is read only once the node has given up on it.
        let (peer, bare) =
            bare_peer(&node.transport, &node.id, Reader::AfterSignal(ended_rx)).await;

        let sent = p2p::rt::time::timeout(
            IO_TIMEOUT,
            node.transport.request(
                &peer,
                services::STREAM_BRANCHABLE,
                vec![0; BODY],
                Outbound::AskAnswered,
            ),
        )
        .await
        .expect("the request waited on a peer that takes none of it");
        let error = sent.expect_err("a request the peer never took succeeded");
        assert!(error.to_string().contains("took no more"), "{error}");
        let _ = ended_tx.try_send(());
        let ended = bare.await.unwrap();
        assert!(
            matches!(
                ended,
                Read::Ended(Some(pinc::ErrorKind::Reset(RESET_STALLED)))
            ),
            "the peer's request stream ended as {ended:?}, not reset stalled"
        );
        node.shutdown().await;
    });
}

/// How much the slow peer reads at each of its steps.
const SLOW_READ: usize = 256 * 1024;

/// The slow peer's pace: one read per step, each step well inside the write
/// deadline, the whole body many deadlines long.
const SLOW_STEP: Duration = Duration::from_millis(25);

#[test]
fn a_slow_peer_that_keeps_taking_the_request_renews_the_write_deadline() {
    run(async {
        let deadline = Duration::from_millis(300);
        let node = TestNode::with_config(node_with_write_timeout(deadline)).await;
        // Reads the whole request at a pace that takes far longer than the
        // deadline.
        let (peer, bare) = bare_peer(&node.transport, &node.id, Reader::Slowly).await;

        let started = p2p::rt::time::Instant::now();
        let sent = p2p::rt::time::timeout(
            IO_TIMEOUT,
            node.transport.request(
                &peer,
                services::STREAM_BRANCHABLE,
                vec![0; BODY],
                Outbound::Tell,
            ),
        )
        .await
        .expect("the request never ended");
        let took = started.elapsed();
        let read = bare.await.unwrap();
        assert!(
            sent.is_ok(),
            "a request the peer kept taking failed after {took:?}: {sent:?}"
        );
        assert_eq!(
            read,
            Read::Took(Ok(BODY + 4)),
            "the peer read the whole framed request"
        );
        assert!(
            took > deadline,
            "the write took {took:?}, inside one deadline: the test proves nothing"
        );
        node.shutdown().await;
    });
}
