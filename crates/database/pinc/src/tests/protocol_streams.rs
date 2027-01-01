//! Embedder stream protocols at their edges: an open refused busy leaves the
//! peer nothing to serve, and a handler blocked writing to an opener that
//! does not read is reset at its deadline.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;

use super::{connect, loopback, run, TestNode, IO_TIMEOUT};
use crate::protocol_stream::RECV_GATHER;
use crate::{
    InboundStream, PincEndpointConfig, Priority, StreamHandler, StreamProtocol, APP_CODE_MAX,
    APP_CODE_MIN, MAX_STREAMS_PER_CONNECTION, RESET_CANCELLED,
};
use p2p::rt::mpsc;
use p2p::transport::P2PTransport;

const STARTED: &[u8] = b"started";
/// Far more than pinc buffers for a session's streams (its 16 MiB pool),
/// the stream window and the receive queue together: a write this large
/// waits on the opener reading.
const FLOOD: usize = 40 * 1024 * 1024;
/// More than an opener that stopped reading can hold: its stream window
/// and its receive queue.
const IN_FLIGHT: usize = 4 * 1024 * 1024;

fn protocol(tag: &'static [u8], deadline: Duration) -> StreamProtocol {
    StreamProtocol::new(tag, Priority::Sync, 1024, deadline)
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.registration")]
fn the_named_connection_stream_limit_is_the_one_applied() {
    assert_eq!(MAX_STREAMS_PER_CONNECTION, 100);
    assert_eq!(
        crate::endpoint::limits(1, crate::PincEndpointConfig::MAX_TOPICS).streams,
        MAX_STREAMS_PER_CONNECTION
    );
}

async fn serving(protocol: StreamProtocol, handler: Arc<dyn StreamHandler>) -> TestNode {
    let mut config = PincEndpointConfig::new(super::seeds(), loopback());
    config.max_connections = 8;
    config.stream_protocols = vec![(protocol, handler)];
    TestNode::with_config(config).await
}

/// Counts the requests it serves and tells `served` of each.
struct Counting {
    count: AtomicUsize,
    served: mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for Counting {
    async fn handle(&self, stream: &mut InboundStream) {
        self.count.fetch_add(1, Ordering::Relaxed);
        let _ = self.served.try_send(());
        if stream.send.write_all(b"served").await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

/// The opener's endpoint has room for its loops, the connection's serve
/// task and one more: the task that opens the stream fits, its pumps do not.
/// A request written before the pumps were placed would reach the peer's
/// handler while the opener hears `busy`, and a retry would run it twice.
#[test]
fn an_open_refused_busy_leaves_the_peer_no_request_to_serve() {
    run(async {
        let (served, mut heard) = mpsc::channel(16);
        let handler = Arc::new(Counting {
            count: AtomicUsize::new(0),
            served,
        });
        let tag: &'static [u8] = b"/test/count/1";
        let server = serving(protocol(tag, Duration::from_secs(5)), handler.clone()).await;
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.max_connections = 8;
        // Four loops, the connection's serve task, the opener.
        config.max_tasks = 6;
        let opener = TestNode::with_config(config).await;
        // The server dials, so the opener holds the link without a dial task.
        connect(&server.transport, &opener.transport).await;
        // Each attempt is refused busy; once the connection's short tasks
        // are gone, every one gets past its opener task to its pumps.
        for _ in 0..20 {
            let opened = opener
                .transport
                .open_stream(
                    &server.id,
                    Vec::new(),
                    &protocol(tag, Duration::from_secs(5)),
                    b"once".to_vec(),
                )
                .await;
            let error = opened
                .err()
                .expect("an open with no room for its pumps succeeded");
            assert!(error.to_string().contains("busy"), "{error}");
            p2p::rt::time::sleep(Duration::from_millis(20)).await;
        }
        let ran = p2p::rt::time::timeout(Duration::from_millis(500), heard.recv()).await;
        assert!(
            ran.is_err(),
            "a request whose open failed reached the handler"
        );
        assert_eq!(handler.count.load(Ordering::Relaxed), 0);
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Writes `started`, then one write far larger than the opener takes
/// without reading, and never returns. Its guard tells `cut` when the node
/// drops it at its deadline.
struct Flood {
    cut: mpsc::Sender<()>,
}

struct CutGuard(mpsc::Sender<()>);

impl Drop for CutGuard {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

#[async_trait]
impl StreamHandler for Flood {
    async fn handle(&self, stream: &mut InboundStream) {
        let _guard = CutGuard(self.cut.clone());
        stream.request.release();
        if stream.send.write_all(STARTED).await.is_ok() {
            let _ = stream.send.write_all(&vec![1; FLOOD]).await;
        }
        std::future::pending::<()>().await;
    }
}

/// The handler's deadline passes while its write waits on an opener that
/// reads nothing: the stream is reset then, so the opener gets no more than
/// was in flight, rather than the whole write once it reads again.
#[test]
fn a_handler_blocked_writing_to_an_opener_that_does_not_read_is_reset_at_its_deadline() {
    run(async {
        let (cut, mut was_cut) = mpsc::channel(4);
        let tag: &'static [u8] = b"/test/flood/1";
        let deadline = Duration::from_millis(300);
        let server = serving(protocol(tag, deadline), Arc::new(Flood { cut })).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (_send, mut recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let mut started = vec![0; STARTED.len()];
        let mut filled = 0;
        while filled < started.len() {
            filled += recv.read(&mut started[filled..]).await.unwrap().unwrap();
        }
        assert_eq!(started, STARTED);
        p2p::rt::time::timeout(IO_TIMEOUT, was_cut.recv())
            .await
            .expect("the handler outlived its deadline");
        let mut buf = vec![0; 64 * 1024];
        let mut read = 0;
        let ended = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                match recv.read(&mut buf).await {
                    Ok(Some(n)) => read += n,
                    Ok(None) => return None,
                    Err(error) => return Some(error),
                }
            }
        })
        .await
        .expect("the stream stayed open past its deadline");
        assert!(
            matches!(
                ended,
                Some(crate::Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "{ended:?}"
        );
        // What was in flight at the deadline: the opener's stream window
        // (pinc's 1.25 MiB) and its receive queue, never the rest.
        assert!(
            read <= IN_FLIGHT,
            "{read} bytes arrived after the deadline: the write went on"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Takes its request and hangs without reading the rest of the stream, until
/// the node drops it at its deadline.
struct Stall {
    cut: mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for Stall {
    async fn handle(&self, stream: &mut InboundStream) {
        let _guard = CutGuard(self.cut.clone());
        stream.request.release();
        std::future::pending::<()>().await;
    }
}

/// Writes `took`, finishes and returns without reading past its request. Its
/// guard tells `returned` once it has.
struct Take {
    returned: mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for Take {
    async fn handle(&self, stream: &mut InboundStream) {
        let _guard = CutGuard(self.returned.clone());
        if stream.send.write_all(b"took").await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

/// Writes `started`, then leaves its receive half unread until `release`.
struct SlowReader {
    release: Arc<regolith::sync::Event>,
}

#[async_trait]
impl StreamHandler for SlowReader {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        if stream.send.write_all(STARTED).await.is_ok() {
            self.release.wait().await;
            let _ = stream.send.finish().await;
        }
    }
}

/// Waits for `release`, then reports every chunk it receives and the bytes
/// they carry.
struct Gathered {
    release: Arc<regolith::sync::Event>,
    result: mpsc::Sender<(Vec<usize>, Vec<u8>)>,
}

#[async_trait]
impl StreamHandler for Gathered {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        self.release.wait().await;
        let mut sizes = Vec::new();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.recv.read_chunk().await.unwrap() {
            sizes.push(chunk.len());
            bytes.extend_from_slice(&chunk);
        }
        let _ = self.result.send((sizes, bytes)).await;
    }
}

/// Answers `echo` after reading the request.
struct Echo;

#[async_trait]
impl StreamHandler for Echo {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        if stream.send.write_all(b"echo").await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

struct Reject {
    code: u64,
}

#[async_trait]
impl StreamHandler for Reject {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let _ = stream.send.reset(self.code).await;
    }
}

struct StopUpload {
    code: u64,
    stopped: mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for StopUpload {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        if stream.recv.stop(self.code).await.is_ok() {
            stream.recv.stop(self.code + 1).await.unwrap();
            assert!(stream.recv.stop(RESET_CANCELLED).await.is_err());
            let _ = self.stopped.send(()).await;
        }
    }
}

/// Tries reserved and unencodable codes on both halves, reports each
/// refusal, then echoes its request and finishes: a refused code leaves the
/// halves usable.
struct Refused {
    refusals: mpsc::Sender<Vec<String>>,
}

#[async_trait]
impl StreamHandler for Refused {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let mut refusals = Vec::new();
        for result in [
            stream.send.reset(RESET_CANCELLED).await,
            stream.recv.stop(RESET_CANCELLED).await,
            stream.send.reset(APP_CODE_MAX + 1).await,
            stream.recv.stop(u64::MAX).await,
        ] {
            refusals.push(match result {
                Err(error) => error.to_string(),
                Ok(()) => "accepted".to_string(),
            });
        }
        let _ = self.refusals.send(refusals).await;
        if stream.send.write_all(b"echo").await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

/// Writes past the stream window to an opener that does not read, then
/// resets with its code while that write is in flight, and reports how
/// both resets went: the second one is a no-op.
struct ResetMidWrite {
    code: u64,
    reset: mpsc::Sender<(bool, bool)>,
}

#[async_trait]
impl StreamHandler for ResetMidWrite {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        for _ in 0..12 {
            if stream.send.write_vec(vec![0; 128 * 1024]).await.is_err() {
                return;
            }
        }
        let first = p2p::rt::time::timeout(Duration::from_secs(1), stream.send.reset(self.code))
            .await
            .is_ok_and(|reset| reset.is_ok());
        let again = stream.send.reset(self.code).await.is_ok();
        let _ = self.reset.send((first, again)).await;
    }
}

struct Hang {
    served: mpsc::Sender<()>,
}

#[async_trait]
impl StreamHandler for Hang {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let _ = self.served.send(()).await;
        std::future::pending::<()>().await;
    }
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.application_code")]
fn a_handler_resets_a_stream_with_its_application_code() {
    run(async {
        let code = APP_CODE_MAX;
        let tag: &'static [u8] = b"/test/reject/1";
        let deadline = Duration::from_secs(5);
        let server = serving(
            protocol(tag, deadline),
            Arc::new(Reject { code }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (_send, mut recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let error = p2p::rt::time::timeout(IO_TIMEOUT, recv.read(&mut [0; 1]))
            .await
            .expect("the stream stayed open")
            .expect_err("a reset stream read as clean");
        assert!(
            matches!(error, crate::Error::StreamReset { code: actual, .. } if actual == code),
            "{error:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.application_code")]
fn a_handler_stops_an_upload_with_its_application_code() {
    run(async {
        let code = APP_CODE_MIN + 2;
        let tag: &'static [u8] = b"/test/stop-upload/1";
        let deadline = Duration::from_secs(5);
        let (stopped, mut was_stopped) = mpsc::channel(1);
        let server = serving(
            protocol(tag, deadline),
            Arc::new(StopUpload { code, stopped }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, _recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, was_stopped.recv())
            .await
            .expect("the handler never stopped its upload")
            .expect("the handler stopped before it reported");
        // The stop is on the wire, not yet seen by the opener: a write may
        // still land locally before it arrives.
        let error = p2p::rt::time::timeout(IO_TIMEOUT, async {
            loop {
                if let Err(error) = send.write_all(b"more").await {
                    break error;
                }
                p2p::rt::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the stopped upload kept taking bytes");
        assert!(
            matches!(error, crate::Error::StreamReset { code: actual, .. } if actual == code),
            "{error:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.application_code")]
fn reserved_and_unencodable_codes_are_refused_and_leave_the_stream_usable() {
    run(async {
        let tag: &'static [u8] = b"/test/refused/1";
        let deadline = Duration::from_secs(5);
        let (refusals, mut heard) = mpsc::channel(1);
        let server = serving(
            protocol(tag, deadline),
            Arc::new(Refused { refusals }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (_send, mut recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let refusals = p2p::rt::time::timeout(IO_TIMEOUT, heard.recv())
            .await
            .expect("the handler never reported")
            .expect("the handler went before it reported");
        let max = APP_CODE_MAX;
        assert_eq!(
            refusals,
            vec![
                format!("stream code 7 is reserved; application codes start at {APP_CODE_MIN}"),
                format!("stream code 7 is reserved; application codes start at {APP_CODE_MIN}"),
                format!(
                    "stream code {} is too large; application codes end at {max}",
                    max + 1
                ),
                format!(
                    "stream code {} is too large; application codes end at {max}",
                    u64::MAX
                ),
            ]
        );
        let reply = p2p::rt::time::timeout(IO_TIMEOUT, recv.read_to_end(64))
            .await
            .expect("the reply never ended")
            .expect("a refused code reached the opener");
        assert_eq!(reply, b"echo");
        opener.shutdown().await;
        server.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.stream_protocols.application_code")]
fn a_reset_abandons_a_write_blocked_on_the_stream_window() {
    run(async {
        let code = APP_CODE_MIN + 1;
        let tag: &'static [u8] = b"/test/reset-mid-write/1";
        let deadline = Duration::from_secs(5);
        let (reset, mut heard) = mpsc::channel(1);
        let server = serving(
            protocol(tag, deadline),
            Arc::new(ResetMidWrite { code, reset }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (_send, mut recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let (first, again) = p2p::rt::time::timeout(IO_TIMEOUT, heard.recv())
            .await
            .expect("the handler never reported")
            .expect("the handler went before it reported");
        assert!(first, "the reset waited on the blocked write");
        assert!(again, "a second reset after a successful one failed");
        let error = drain(&mut recv)
            .await
            .expect("a reset stream read as clean");
        assert!(
            matches!(error, crate::Error::StreamReset { code: actual, .. } if actual == code),
            "{error:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

#[test]
fn a_protocol_limit_resets_excess_streams_busy_before_the_handler() {
    run(async {
        let tag: &'static [u8] = b"/test/limited/1";
        let deadline = Duration::from_secs(5);
        let limited = protocol(tag, deadline).with_max_streams_per_peer(2);
        let (served, mut starts) = mpsc::channel(4);
        let server = serving(limited, Arc::new(Hang { served }) as Arc<dyn StreamHandler>).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let mut held = Vec::new();
        for _ in 0..2 {
            let (send, recv) = opener
                .transport
                .open_stream(&server.id, addrs.clone(), &limited, b"go".to_vec())
                .await
                .unwrap();
            held.push((send, recv));
            p2p::rt::time::timeout(IO_TIMEOUT, starts.recv())
                .await
                .expect("an admitted stream did not reach its handler")
                .expect("the handler did not report its start");
        }
        let excess = opener
            .transport
            .open_stream(&server.id, addrs, &limited, b"go".to_vec())
            .await;
        let error = match excess {
            Err(error) => error,
            Ok((mut send, mut recv)) => match send.write_all(b"more").await {
                Err(error) => error,
                Ok(()) => recv
                    .read(&mut [0; 1])
                    .await
                    .expect_err("the excess stream stayed open"),
            },
        };
        assert!(
            matches!(error, crate::Error::StreamReset { code, .. } if code == crate::RESET_BUSY),
            "{error:?}"
        );
        assert!(
            p2p::rt::time::timeout(Duration::from_millis(100), starts.recv())
                .await
                .is_err(),
            "the excess stream reached the handler"
        );
        drop(held);
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// The receive bridge is bounded: an upload whose handler is not reading
/// fills it and waits on the stream window, while the endpoint still serves a
/// different protocol on the same connection.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_slow_reader_only_stalls_its_own_stream() {
    run(async {
        let release = Arc::new(regolith::sync::Event::new());
        let slow_tag: &'static [u8] = b"/test/slow-reader/1";
        let echo_tag: &'static [u8] = b"/test/echo/1";
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.max_connections = 8;
        config.stream_protocols = vec![
            (
                protocol(slow_tag, Duration::from_secs(5)),
                Arc::new(SlowReader {
                    release: Arc::clone(&release),
                }) as Arc<dyn StreamHandler>,
            ),
            (
                protocol(echo_tag, Duration::from_secs(5)),
                Arc::new(Echo) as Arc<dyn StreamHandler>,
            ),
        ];
        let server = TestNode::with_config(config).await;
        let opener = TestNode::spawn().await;
        connect(&server.transport, &opener.transport).await;
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                Vec::new(),
                &protocol(slow_tag, Duration::from_secs(5)),
                b"upload".to_vec(),
            )
            .await
            .unwrap();
        let mut started = vec![0; STARTED.len()];
        let mut filled = 0;
        while filled < started.len() {
            filled += recv.read(&mut started[filled..]).await.unwrap().unwrap();
        }
        assert_eq!(started, STARTED);

        let upload = send.write_vec(vec![1; FLOOD]);
        let echo = async {
            let (mut send, mut recv) = opener
                .transport
                .open_stream(
                    &server.id,
                    Vec::new(),
                    &protocol(echo_tag, Duration::from_secs(5)),
                    b"ping".to_vec(),
                )
                .await
                .unwrap();
            send.finish().await.unwrap();
            recv.read_to_end(16).await.unwrap()
        };
        let (upload, echo) = futures::join!(
            p2p::rt::time::timeout(Duration::from_millis(250), upload),
            p2p::rt::time::timeout(IO_TIMEOUT, echo),
        );
        assert!(
            upload.is_err(),
            "the upload did not wait on the slow reader"
        );
        assert_eq!(echo.unwrap(), b"echo");
        release.set();
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Every chunk the receive bridge hands on stays within its gather cap, and
/// the bytes cross the stream unchanged.
#[test]
fn receive_chunks_stay_within_the_gather_cap_and_in_order() {
    run(async {
        let release = Arc::new(regolith::sync::Event::new());
        let (result, mut received) = mpsc::channel(1);
        let tag: &'static [u8] = b"/test/gather/1";
        let deadline = Duration::from_secs(5);
        let server = serving(
            protocol(tag, deadline),
            Arc::new(Gathered {
                release: Arc::clone(&release),
                result,
            }),
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, _recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, deadline),
                b"gather".to_vec(),
            )
            .await
            .unwrap();
        let bytes: Vec<u8> = (0..RECV_GATHER * 4 + 16 * 1024)
            .map(|index| (index % 251) as u8)
            .collect();
        let upload = async {
            send.write_vec(bytes.clone()).await.unwrap();
            send.finish().await.unwrap();
        };
        let wait_to_release = async {
            p2p::rt::time::sleep(Duration::from_millis(300)).await;
            release.set();
        };
        futures::join!(upload, wait_to_release);
        let (sizes, gathered) = p2p::rt::time::timeout(IO_TIMEOUT, received.recv())
            .await
            .expect("the handler never finished")
            .expect("the handler task ended");
        assert!(!sizes.is_empty());
        assert!(
            sizes.iter().all(|size| *size <= RECV_GATHER),
            "chunk sizes: {sizes:?}"
        );
        assert_eq!(gathered, bytes);
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Reads `recv` until it ends or fails.
async fn drain(recv: &mut crate::ProtocolRecvStream) -> Option<crate::Error> {
    p2p::rt::time::timeout(IO_TIMEOUT, async {
        loop {
            match recv.read_chunk().await {
                Ok(Some(_)) => {}
                Ok(None) => return None,
                Err(error) => return Some(error),
            }
        }
    })
    .await
    .expect("the stream stayed open")
}

/// An upload-only opener finishes after the serving node cancelled the
/// stream at the handler's deadline: what it wrote was never taken, so its
/// finish fails rather than reading as delivered.
#[test]
fn a_finish_after_the_handler_was_cut_at_its_deadline_fails() {
    run(async {
        let (cut, mut was_cut) = mpsc::channel(4);
        let tag: &'static [u8] = b"/test/stall/1";
        let deadline = Duration::from_millis(200);
        let server = serving(protocol(tag, deadline), Arc::new(Stall { cut })).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, deadline),
                b"upload".to_vec(),
            )
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, was_cut.recv())
            .await
            .expect("the handler outlived its deadline");
        // The cut stops the upload half before it resets the reply half.
        let ended = drain(&mut recv).await;
        assert!(
            matches!(
                ended,
                Some(crate::Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "{ended:?}"
        );
        let finished = send.finish().await;
        assert!(
            matches!(
                finished,
                Err(crate::Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "a finish after the cancel read as {finished:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// A handler that returns stops the stream with `STOP_HANDLED`, and the
/// opener's finish after that holds.
#[test]
fn a_finish_after_the_handler_returned_holds() {
    run(async {
        let (returned, mut has_returned) = mpsc::channel(4);
        let tag: &'static [u8] = b"/test/take/1";
        let deadline = Duration::from_secs(5);
        let server = serving(protocol(tag, deadline), Arc::new(Take { returned })).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, deadline),
                b"upload".to_vec(),
            )
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, has_returned.recv())
            .await
            .expect("the handler never returned");
        assert_eq!(recv.read_to_end(64).await.unwrap(), b"took");
        send.finish()
            .await
            .expect("a finish after the handler returned holds");
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Waits for the opener to stop its upload and reports the reset it saw.
struct ObserveStop {
    stopped: mpsc::Sender<crate::Error>,
}

#[async_trait]
impl StreamHandler for ObserveStop {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let error = stream
            .recv
            .read(&mut [0; 1])
            .await
            .expect_err("the handler's receive half ended cleanly");
        let _ = self.stopped.send(error).await;
    }
}

/// Replies in full and finishes, then waits for the opener's upload to end
/// and reports how it did.
struct ReplyThenObserveStop {
    reply: Vec<u8>,
    stopped: mpsc::Sender<crate::Error>,
}

#[async_trait]
impl StreamHandler for ReplyThenObserveStop {
    async fn handle(&self, stream: &mut InboundStream) {
        if stream.send.write_all(&self.reply).await.is_err() || stream.send.finish().await.is_err()
        {
            return;
        }
        let error = stream
            .recv
            .read(&mut [0; 1])
            .await
            .expect_err("the handler's receive half ended cleanly");
        let _ = self.stopped.send(error).await;
    }
}

/// An opener that never finished its own half reads a whole reply after the
/// deadline: the peer ended it first. Only its writes fail.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn a_reply_that_ended_before_the_deadline_reads_whole_after_it() {
    assert_a_reply_reads_whole_after_the_deadline(b"/test/replied/1", b"whole".to_vec());
}

/// The same reply, longer than the receive queue holds, to an opener that
/// reads nothing until its deadline passed: the part still waiting for the
/// queue and the end behind it are read too.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn a_reply_longer_than_the_queue_reads_whole_after_the_deadline() {
    let reply = (0..RECV_GATHER * 16)
        .map(|index| (index % 251) as u8)
        .collect();
    assert_a_reply_reads_whole_after_the_deadline(b"/test/long-reply/1", reply);
}

fn assert_a_reply_reads_whole_after_the_deadline(tag: &'static [u8], reply: Vec<u8>) {
    run(async move {
        let (stopped, mut observed) = mpsc::channel(1);
        let server = serving(
            protocol(tag, Duration::from_secs(5)),
            Arc::new(ReplyThenObserveStop {
                reply: reply.clone(),
                stopped,
            }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, Duration::from_millis(500)),
                b"go".to_vec(),
            )
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, observed.recv())
            .await
            .expect("the opener's deadline never cut its upload")
            .expect("the handler stopped before reporting");
        let read = recv
            .read_to_end(reply.len())
            .await
            .expect("a whole reply failed after the deadline");
        assert!(
            read == reply,
            "read {} of {} bytes",
            read.len(),
            reply.len()
        );
        let write = send
            .write_all(b"more")
            .await
            .expect_err("a write after the deadline succeeded");
        assert!(matches!(write, crate::Error::StreamDeadline), "{write:?}");
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Reads the opener's upload to its end, reports how it ended, then answers
/// nothing.
struct ObserveEndThenHold {
    ended: mpsc::Sender<crate::Result<Option<usize>>>,
}

#[async_trait]
impl StreamHandler for ObserveEndThenHold {
    async fn handle(&self, stream: &mut InboundStream) {
        let end = stream.recv.read(&mut [0; 1]).await;
        let _ = self.ended.send(end).await;
        std::future::pending::<()>().await;
    }
}

/// An opener that finished its send half before the deadline keeps that clean
/// end: the handler read it, and a write after the deadline fails as after any
/// finish, while the unanswered read fails at the deadline.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn a_send_half_finished_before_the_deadline_is_not_reset_by_it() {
    run(async {
        let tag: &'static [u8] = b"/test/finished/1";
        let (ended, mut observed) = mpsc::channel(1);
        let server = serving(
            protocol(tag, Duration::from_secs(5)),
            Arc::new(ObserveEndThenHold { ended }),
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, Duration::from_millis(500)),
                b"go".to_vec(),
            )
            .await
            .unwrap();
        send.finish().await.unwrap();
        let end = p2p::rt::time::timeout(IO_TIMEOUT, observed.recv())
            .await
            .expect("the handler never saw the upload end")
            .expect("the handler stopped before reporting");
        assert!(matches!(end, Ok(None)), "{end:?}");
        let read = p2p::rt::time::timeout(IO_TIMEOUT, recv.read(&mut [0; 1]))
            .await
            .expect("the opener outlived its protocol deadline")
            .expect_err("a read from a silent handler succeeded");
        assert!(matches!(read, crate::Error::StreamDeadline), "{read:?}");
        let write = send
            .write_all(b"more")
            .await
            .expect_err("a write after the finish succeeded");
        assert!(
            matches!(write, crate::Error::ConnectionClosed { source: None }),
            "{write:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// The serving node cuts its handler before the opener's deadline, and the
/// reset is already queued for a reader that has not read yet. The deadline
/// passing after that does not take the stream over: writes and every read
/// report the peer's reset.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn a_reset_queued_before_the_deadline_is_what_writes_and_reads_report_after_it() {
    run(async {
        let cut_tag: &'static [u8] = b"/test/cut-early/1";
        let later_tag: &'static [u8] = b"/test/later/1";
        let deadline = Duration::from_millis(500);
        let (cut, mut was_cut) = mpsc::channel(4);
        let (stopped, mut observed) = mpsc::channel(1);
        let mut config = PincEndpointConfig::new(seed(), loopback());
        config.max_connections = 8;
        config.stream_protocols = vec![
            (
                protocol(cut_tag, Duration::from_millis(50)),
                Arc::new(Stall { cut }) as Arc<dyn StreamHandler>,
            ),
            (
                protocol(later_tag, Duration::from_secs(5)),
                Arc::new(ObserveStop { stopped }) as Arc<dyn StreamHandler>,
            ),
        ];
        let server = TestNode::with_config(config).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs.clone(),
                &protocol(cut_tag, deadline),
                b"go".to_vec(),
            )
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, was_cut.recv())
            .await
            .expect("the handler outlived its deadline");
        // Opened later with the same deadline: once the peer hears this one
        // was cut, the first one's deadline has passed too.
        let _later = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(later_tag, deadline),
                b"go".to_vec(),
            )
            .await
            .unwrap();
        p2p::rt::time::timeout(IO_TIMEOUT, observed.recv())
            .await
            .expect("the opener's deadline never passed")
            .expect("the handler stopped before reporting");
        let write = send.write_all(b"more").await;
        let first = recv.read(&mut [0; 1]).await.map(|_| ());
        let second = recv.read(&mut [0; 1]).await.map(|_| ());
        for (what, ended) in [("write", write), ("read", first), ("next read", second)] {
            assert!(
                matches!(
                    ended,
                    Err(crate::Error::StreamReset {
                        code: RESET_CANCELLED,
                        ..
                    })
                ),
                "the {what} reported {ended:?}"
            );
        }
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// The opener's own protocol deadline bounds a read from a peer that never
/// answers and a write to it, and the serving handler sees the reset.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
fn an_opener_read_and_write_fail_at_the_protocol_deadline() {
    run(async {
        let tag: &'static [u8] = b"/test/silent/1";
        let (stopped, mut observed) = mpsc::channel(1);
        let server = serving(
            protocol(tag, Duration::from_secs(5)),
            Arc::new(ObserveStop { stopped }) as Arc<dyn StreamHandler>,
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let start = Instant::now();
        let (mut send, mut recv) = opener
            .transport
            .open_stream(
                &server.id,
                addrs,
                &protocol(tag, Duration::from_millis(200)),
                b"go".to_vec(),
            )
            .await
            .unwrap();
        let error = p2p::rt::time::timeout(IO_TIMEOUT, recv.read(&mut [0; 1]))
            .await
            .expect("the opener outlived its protocol deadline")
            .expect_err("a silent peer read as a clean end");
        assert!(matches!(error, crate::Error::StreamDeadline), "{error:?}");
        assert!(start.elapsed() < Duration::from_secs(2));
        let write = send
            .write_all(b"more")
            .await
            .expect_err("a write after the deadline succeeded");
        assert!(matches!(write, crate::Error::StreamDeadline), "{write:?}");
        let observed = p2p::rt::time::timeout(IO_TIMEOUT, observed.recv())
            .await
            .expect("the handler did not observe the opener's reset")
            .expect("the handler stopped before reporting");
        assert!(
            matches!(
                observed,
                crate::Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                }
            ),
            "{observed:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}

/// Sleeps past the edge runtime's task deadline, well within its own, then
/// writes `late` and finishes.
struct Late;

#[async_trait]
impl StreamHandler for Late {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        p2p::rt::time::sleep(Duration::from_millis(800)).await;
        if stream.send.write_all(b"late").await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

/// The serving endpoint's edge cuts its tasks after 200 ms; the protocol
/// allows 5 s. The handler runs to its reply: only the protocol's deadline
/// bounds it.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.own")]
fn a_handler_runs_past_the_edge_task_deadline_up_to_its_own() {
    let runtime = edge::EdgeRuntime::start(edge::EdgeConfig {
        deadline: Duration::from_millis(200),
        ..Default::default()
    })
    .unwrap();
    let short = runtime.edge().clone();
    run(async move {
        let tag: &'static [u8] = b"/test/late/1";
        let deadline = Duration::from_secs(5);
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.max_connections = 8;
        config.stream_protocols = vec![(protocol(tag, deadline), Arc::new(Late))];
        let server = TestNode::with_config_on(config, short).await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (_send, mut recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let reply = p2p::rt::time::timeout(IO_TIMEOUT, recv.read_to_end(64))
            .await
            .expect("the reply never came");
        assert_eq!(reply.unwrap(), b"late");
        opener.shutdown().await;
        server.shutdown().await;
    });
    runtime.shutdown().unwrap();
}

/// Blocks its thread without reading its stream until `released`, as a
/// handler stuck in synchronous code; fifteen seconds at most, so a failed
/// run still ends.
struct Wedged {
    released: Arc<AtomicBool>,
}

#[async_trait]
impl StreamHandler for Wedged {
    async fn handle(&self, stream: &mut InboundStream) {
        stream.request.release();
        let start = std::time::Instant::now();
        while !self.released.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// An upload fills the receive queue of a handler stuck in synchronous code.
/// At the deadline the node stops the stream at once, so the opener's
/// pending write fails with code 7 while the handler is still stuck.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.deadline.blocked")]
fn an_upload_to_a_stuck_handler_is_stopped_at_its_deadline() {
    run(async {
        let tag: &'static [u8] = b"/test/wedged/1";
        let deadline = Duration::from_millis(500);
        let released = Arc::new(AtomicBool::new(false));
        let server = serving(
            protocol(tag, deadline),
            Arc::new(Wedged {
                released: Arc::clone(&released),
            }),
        )
        .await;
        let opener = TestNode::spawn().await;
        let addrs = server.transport.listen_addresses().await.unwrap();
        let (mut send, _recv) = opener
            .transport
            .open_stream(&server.id, addrs, &protocol(tag, deadline), b"go".to_vec())
            .await
            .unwrap();
        let upload = p2p::rt::time::timeout(IO_TIMEOUT, send.write_vec(vec![1; IN_FLIGHT])).await;
        released.store(true, Ordering::Release);
        let upload = upload.expect("the upload waited on the stuck handler");
        assert!(
            matches!(
                upload,
                Err(crate::Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "the upload ended with {upload:?}"
        );
        opener.shutdown().await;
        server.shutdown().await;
    });
}
