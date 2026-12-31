//! What is left of an upload a route answered without reading to its end.
//!
//! A server that answers and closes while the client is still sending resets
//! the connection, and the reset can destroy the answer before the client
//! reads it. A refused backup import is the case (`defra.backup.car.import
//! .refusal`): its refusal comes before the file's first byte, and the file
//! is large. When such a request ends with its body unread, the rest is read
//! and dropped on a task of its own, so the answer leaves at once and the
//! connection closes cleanly once the client has finished sending. The task is
//! bounded in bytes, in time and in how many run at once, and ends with the
//! runtime, so an upload that never ends cannot hold the connection open.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, BodyDataStream, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header::EXPECT;
use axum::http::Version;
use edge::Edge;
use futures::{Stream, StreamExt};

/// The most bytes read and dropped after an answer: more than a refused
/// import's client has sent by the time it reads the answer, and a bound on
/// what an endless upload costs.
const DRAIN_BYTES: u64 = 256 << 20;

/// The longest the rest of an upload is read for after an answer.
const DRAIN_TIME: Duration = Duration::from_secs(30);

/// The longest the client may go without sending the next piece while the
/// rest of its upload is read.
const DRAIN_IDLE: Duration = Duration::from_secs(5);

/// The most uploads read at once after an answer; a refusal past it closes
/// its connection as it did before the rest was read.
const MAX_DRAINS: usize = 256;

/// The uploads being read after an answer, counted against [`MAX_DRAINS`].
#[derive(Default)]
pub(crate) struct Drains {
    running: AtomicUsize,
}

impl Drains {
    /// A place to read one more upload, if one is free.
    fn enter(self: &Arc<Self>) -> Option<Slot> {
        self.running
            .try_update(Ordering::AcqRel, Ordering::Acquire, |running| {
                (running < MAX_DRAINS).then_some(running + 1)
            })
            .ok()
            .map(|_| Slot(Arc::clone(self)))
    }
}

/// A place taken in [`Drains`], given back when the drain ends.
struct Slot(Arc<Drains>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Marks a request whose body already hands what is left to a drain, so a
/// request that passes the server's admission twice is wrapped once.
#[derive(Clone, Copy)]
struct Drained;

/// `request` with a body that, when dropped before its end, hands what is
/// left to a bounded drain on `edge`. A request with no body to read is left
/// as it is, and so is one on HTTP/2, where an answer is not lost to the
/// stream that is closed after it.
pub(crate) fn drained_when_left(
    mut request: Request,
    edge: &Edge,
    drains: &Arc<Drains>,
) -> Request {
    if request.extensions().get::<Drained>().is_some()
        || request.version() == Version::HTTP_2
        || request.body().is_end_stream()
    {
        return request;
    }
    request.extensions_mut().insert(Drained);
    // A client that asked to be told when to send its body has sent none
    // until the node reads it: a refusal before that reads none, and the
    // client is never asked for the file. hyper holds a body back only for
    // HTTP/1.1 and later, and only when the last `Expect` value is exactly
    // `100-continue`, in any case; any other request sends its body at once.
    let held_back = request.version() > Version::HTTP_10
        && request
            .headers()
            .get_all(EXPECT)
            .iter()
            .next_back()
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"100-continue"));
    let (parts, body) = request.into_parts();
    let body = Body::from_stream(Unread {
        frames: Some(body.into_data_stream()),
        edge: edge.clone(),
        drains: Arc::clone(drains),
        held_back,
        polled: false,
    });
    Request::from_parts(parts, body)
}

/// A request body that remembers whether its end was read.
struct Unread {
    /// The body, until it ends or fails.
    frames: Option<BodyDataStream>,
    edge: Edge,
    drains: Arc<Drains>,
    /// Whether the client asked for `100 Continue` before sending.
    held_back: bool,
    /// Whether the body was read at all.
    polled: bool,
}

impl Stream for Unread {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let Some(frames) = this.frames.as_mut() else {
            return Poll::Ready(None);
        };
        this.polled = true;
        let next = Pin::new(frames).poll_next(cx);
        if matches!(next, Poll::Ready(None | Some(Err(_)))) {
            this.frames = None;
        }
        next
    }
}

impl Drop for Unread {
    fn drop(&mut self) {
        let Some(frames) = self.frames.take() else {
            return;
        };
        if self.held_back && !self.polled {
            return;
        }
        match self.drains.enter() {
            // Detached: the drain ends on its own bounds, or with the runtime.
            Some(slot) => self.edge.spawn_service(drain(frames, slot)).detach(),
            None => tracing::debug!(
                limit = MAX_DRAINS,
                "too many refused uploads are being read; closing this one's connection"
            ),
        }
    }
}

/// Reads and drops `frames` up to the bounds, holding `slot` while it does.
async fn drain(mut frames: BodyDataStream, slot: Slot) {
    let mut left = DRAIN_BYTES;
    let read = async {
        loop {
            match nuclei::time::timeout(DRAIN_IDLE, frames.next()).await {
                Ok(Some(Ok(piece))) => {
                    // At the bound, stop: never read a piece past it.
                    left = left.saturating_sub(piece.len() as u64);
                    if left == 0 {
                        return Ended::Bytes;
                    }
                }
                Ok(Some(Err(error))) => return Ended::Failed(error),
                Ok(None) => return Ended::Complete,
                Err(_) => return Ended::Idle,
            }
        }
    };
    match nuclei::time::timeout(DRAIN_TIME, read).await {
        Ok(Ended::Complete) => {}
        Ok(Ended::Bytes) => tracing::debug!(
            bytes = DRAIN_BYTES,
            "a refused upload sent more than is read after an answer; closing"
        ),
        Ok(Ended::Idle) => tracing::debug!(
            seconds = DRAIN_IDLE.as_secs(),
            "a refused upload sent nothing for the time read for it; closing"
        ),
        Ok(Ended::Failed(error)) => {
            tracing::debug!(%error, "a refused upload ended in an error while it was read after an answer")
        }
        Err(_) => tracing::debug!(
            seconds = DRAIN_TIME.as_secs(),
            "a refused upload was still sending after the time read for it; closing"
        ),
    }
    drop(slot);
}

/// How reading the rest of an upload ended.
enum Ended {
    /// The client sent all of it.
    Complete,
    /// The bytes read for it ran out.
    Bytes,
    /// The client sent nothing for too long.
    Idle,
    /// The connection failed under it.
    Failed(axum::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use regolith::sync::Event;
    use std::sync::atomic::AtomicU64;

    /// Sets its event when it is dropped.
    struct SetOnDrop(Arc<Event>);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.set();
        }
    }

    /// An upload under watch: `read` is set when its body is first read, and
    /// `let_go` when it is dropped. It sends a piece, then one per `pace`, or
    /// nothing more when there is none.
    struct Watched {
        read: Arc<Event>,
        let_go: Arc<Event>,
    }

    fn watched(pace: Option<Duration>, expect: bool) -> (Request, Watched) {
        watched_with(
            pace,
            Version::HTTP_11,
            if expect { &["100-continue"] } else { &[] },
        )
    }

    /// [`watched`] on `version`, with each of `expects` as an `Expect` header.
    fn watched_with(
        pace: Option<Duration>,
        version: Version,
        expects: &[&str],
    ) -> (Request, Watched) {
        let read = Arc::new(Event::new());
        let let_go = Arc::new(Event::new());
        let held = SetOnDrop(Arc::clone(&let_go));
        let first = Arc::clone(&read);
        let stream = async_stream::stream! {
            let _held = held;
            first.set();
            loop {
                yield Ok::<_, std::convert::Infallible>(Bytes::from_static(b"piece"));
                match pace {
                    Some(pace) => nuclei::time::sleep(pace).await,
                    None => std::future::pending::<()>().await,
                }
            }
        };
        let mut request = Request::post("/api/v0/backup/import").version(version);
        for expect in expects {
            request = request.header(EXPECT, *expect);
        }
        let request = request.body(Body::from_stream(stream)).unwrap();
        (request, Watched { read, let_go })
    }

    /// Whether `event` is set within `within`.
    async fn set_within(event: &Event, within: Duration) -> bool {
        nuclei::time::timeout(within, event.wait()).await.is_ok()
    }

    /// An upload dropped unread, still sending, is read for the time bound,
    /// no longer and no shorter.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn an_upload_left_unread_is_read_for_the_time_bound() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let (request, upload) = watched(Some(Duration::from_secs(1)), false);
            let request = drained_when_left(request, &edge, &drains);
            // Nothing reads the body until the request is dropped unread.
            assert!(!set_within(&upload.read, Duration::from_secs(1)).await);
            drop(request);
            assert!(set_within(&upload.read, Duration::from_secs(1)).await);
            assert!(
                !set_within(&upload.let_go, DRAIN_TIME - Duration::from_secs(2)).await,
                "the upload is let go of before its time bound"
            );
            assert!(
                set_within(&upload.let_go, Duration::from_secs(4)).await,
                "the upload is not let go of at its time bound"
            );
        });
    }

    /// An upload that stops sending is let go of once it has sent nothing for
    /// the idle bound.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn an_upload_that_stops_sending_is_let_go_of_at_the_idle_bound() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let (request, upload) = watched(None, false);
            drop(drained_when_left(request, &edge, &drains));
            assert!(set_within(&upload.read, Duration::from_secs(1)).await);
            assert!(!set_within(&upload.let_go, DRAIN_IDLE - Duration::from_secs(2)).await);
            assert!(
                set_within(&upload.let_go, Duration::from_secs(4)).await,
                "an upload that sends nothing is not let go of at the idle bound"
            );
        });
    }

    /// The runtime's shutdown ends the reading at once.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn the_runtimes_shutdown_ends_the_reading() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let scope = edge.scope();
            let (request, upload) = watched(Some(Duration::from_secs(1)), false);
            drop(drained_when_left(request, scope.edge(), &drains));
            assert!(set_within(&upload.read, Duration::from_secs(1)).await);
            scope.close();
            assert!(
                set_within(&upload.let_go, Duration::from_secs(1)).await,
                "the reading outlives the runtime's shutdown"
            );
        });
    }

    /// A client that asked for `100 Continue` has sent nothing a refusal
    /// before the first read leaves unread: reading would ask for the file.
    /// Once the node has read it, the client is sending and the rest is read.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn a_body_the_client_holds_back_is_read_only_once_it_is_asked_for() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let (request, upload) = watched(None, true);
            drop(drained_when_left(request, &edge, &drains));
            assert!(
                set_within(&upload.let_go, Duration::from_secs(1)).await,
                "a body never asked for is held"
            );
            assert!(!upload.read.is_set(), "a body never asked for is read");

            let (request, upload) = watched(None, true);
            let mut body = drained_when_left(request, &edge, &drains)
                .into_body()
                .into_data_stream();
            assert!(body.next().await.is_some());
            drop(body);
            assert!(
                !set_within(&upload.let_go, DRAIN_IDLE - Duration::from_secs(2)).await,
                "the rest of a body the node asked for is not read"
            );
        });
    }

    /// Only `100-continue`, in any case, as the last `Expect` value, on
    /// HTTP/1.1 or later, holds a body back: hyper sends any other body at
    /// once, so a refusal that leaves it unread must read the rest.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn only_the_hundred_continue_token_holds_a_body_back() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let cases: [(Version, &[&str], bool); 6] = [
                (Version::HTTP_11, &["100-CONTINUE"], true),
                (Version::HTTP_11, &["x"], false),
                (Version::HTTP_10, &["100-continue"], false),
                (Version::HTTP_11, &["100-continue", "x"], false),
                (Version::HTTP_11, &["x", "100-continue"], true),
                (Version::HTTP_11, &[], false),
            ];
            for (version, expects, held) in cases {
                let (request, upload) = watched_with(None, version, expects);
                drop(drained_when_left(request, &edge, &drains));
                assert_eq!(
                    !set_within(&upload.read, Duration::from_secs(1)).await,
                    held,
                    "{version:?} {expects:?}: a body is held back exactly when hyper holds it back"
                );
            }
        });
    }

    /// An upload that sends for ever is read for the byte bound and no
    /// further.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn an_upload_is_read_for_the_byte_bound_and_no_further() {
        static PIECE: [u8; 1 << 20] = [0; 1 << 20];
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let let_go = Arc::new(Event::new());
            let sent = Arc::new(AtomicU64::new(0));
            let stream = {
                let (held, sent) = (SetOnDrop(Arc::clone(&let_go)), Arc::clone(&sent));
                async_stream::stream! {
                    let _held = held;
                    loop {
                        sent.fetch_add(PIECE.len() as u64, Ordering::Relaxed);
                        yield Ok::<_, std::convert::Infallible>(Bytes::from_static(&PIECE));
                        nuclei::time::sleep(Duration::from_millis(1)).await;
                    }
                }
            };
            let request = Request::post("/api/v0/backup/import")
                .body(Body::from_stream(stream))
                .unwrap();
            drop(drained_when_left(request, &edge, &drains));
            assert!(
                set_within(&let_go, Duration::from_secs(2)).await,
                "the upload is still read past the byte bound"
            );
            assert_eq!(
                sent.load(Ordering::Relaxed),
                DRAIN_BYTES,
                "the drain read a different number of bytes than its bound"
            );
        });
    }

    /// No more than the bound are read at once; a refusal past it closes as
    /// it did before, and a place freed is taken again.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.refusal")]
    fn no_more_than_the_bound_of_uploads_are_read_at_once() {
        edge::testing::paused(|edge| async move {
            let drains = Arc::new(Drains::default());
            let mut reading = Vec::new();
            for _ in 0..MAX_DRAINS {
                let (request, upload) = watched(None, false);
                drop(drained_when_left(request, &edge, &drains));
                reading.push(upload);
            }
            for upload in &reading {
                assert!(set_within(&upload.read, Duration::from_secs(1)).await);
            }
            let (request, over) = watched(None, false);
            drop(drained_when_left(request, &edge, &drains));
            assert!(
                set_within(&over.let_go, Duration::from_secs(1)).await,
                "an upload past the bound is read"
            );
            assert!(!over.read.is_set());

            // The places come free as the reading ends.
            assert!(set_within(&reading[0].let_go, DRAIN_IDLE + Duration::from_secs(1)).await);
            let (request, next) = watched(None, false);
            drop(drained_when_left(request, &edge, &drains));
            assert!(
                set_within(&next.read, Duration::from_secs(1)).await,
                "a place that came free is not taken again"
            );
        });
    }
}
