//! What ends a block backup stream is seen even by a stream whose sender, or
//! whose pages, are always ready, and each loop lets go of what it holds
//! before it writes a refusal. Nothing here waits on a clock: a stream ends
//! when a counter says so, and the loops are driven with scripted ends.

use std::collections::VecDeque;
use std::future::{pending, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;

use futures::FutureExt;

use super::*;

const EXPIRED: &str = "auth token has expired";
const REFUSED: &str = "the node API is not served over P2P while node access control is off";

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

/// Ends the stream with `reason` once `counter` reaches `at`.
fn ending(counter: &Arc<AtomicUsize>, at: usize, reason: Option<&'static str>) -> Closing<'static> {
    let counter = Arc::clone(counter);
    Box::pin(poll_fn(move |cx| {
        match counter.load(Ordering::SeqCst) >= at {
            true => Poll::Ready(reason.map(|text| Failure::new(403, text))),
            false => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }))
}

/// A sender that never stalls: a piece whenever it is asked, and the end after
/// `pieces` of them, when it says.
struct Endless {
    taken: Arc<AtomicUsize>,
    pieces: Option<usize>,
}

impl Source for Endless {
    async fn next(&mut self) -> Result<Piece, Lost> {
        let taken = self.taken.fetch_add(1, Ordering::SeqCst) + 1;
        match self.pieces {
            Some(pieces) if taken > pieces => Ok(Piece::End),
            _ => Ok(Piece::Chunk(vec![1])),
        }
    }
}

#[derive(Default)]
struct Seen {
    pushed: Arc<AtomicUsize>,
    finished: AtomicBool,
    aborted: AtomicBool,
    /// Bumped as `finish` begins.
    finishing: Arc<AtomicUsize>,
}

/// A sink that records what it was asked, and takes a piece at once unless it
/// is told to stop, or to hold it.
struct Recorder<const CUT: bool> {
    seen: Arc<Seen>,
    hold_pushes: bool,
    stopped: Option<Failure>,
}

impl<const CUT: bool> Recorder<CUT> {
    fn new(seen: &Arc<Seen>) -> Self {
        Self {
            seen: Arc::clone(seen),
            hold_pushes: false,
            stopped: None,
        }
    }
}

impl<const CUT: bool> Sink for Recorder<CUT> {
    type Done = ();
    const CUTTABLE_FINISH: bool = CUT;

    async fn push(&mut self, _bytes: Vec<u8>) -> Result<(), Failure> {
        self.seen.pushed.fetch_add(1, Ordering::SeqCst);
        if self.hold_pushes {
            pending::<()>().await;
        }
        Ok(())
    }

    async fn stopped(&mut self) -> Failure {
        match self.stopped.take() {
            Some(failure) => failure,
            None => pending().await,
        }
    }

    fn reached(&self) -> bool {
        self.seen.pushed.load(Ordering::SeqCst) > 0
    }

    async fn finish(self) -> Result<(), Failure> {
        self.seen.finishing.fetch_add(1, Ordering::SeqCst);
        // One turn of the loop, in which what ends the stream may be seen.
        let mut turned = false;
        poll_fn(|cx| match std::mem::replace(&mut turned, true) {
            true => Poll::Ready(()),
            false => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await;
        self.seen.finished.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn abort(self) {
        self.seen.aborted.store(true, Ordering::SeqCst);
    }
}

fn expired(pumped: &Pumped<()>) -> bool {
    matches!(pumped, Pumped::Ends(Some(failure)) if failure.message == EXPIRED)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_import_whose_token_ends_is_cut_though_its_sender_never_stalls() {
    edge::testing::edge()
        .block_on(async {
            let (taken, seen) = (counter(), Arc::new(Seen::default()));
            let mut source = Endless {
                taken: Arc::clone(&taken),
                pieces: None,
            };
            let mut closing = ending(&taken, 5, Some(EXPIRED));
            let (pumped, reached) =
                pump(Recorder::<false>::new(&seen), &mut source, &mut closing).await;
            assert!(expired(&pumped));
            assert!(reached);
            assert_eq!(taken.load(Ordering::SeqCst), 5, "the node read on");
            // The piece read as the end came is not handed on.
            assert_eq!(seen.pushed.load(Ordering::SeqCst), 4);
            assert!(
                !seen.finished.load(Ordering::SeqCst),
                "an import was recorded"
            );
            assert!(seen.aborted.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn a_chain_upload_is_cut_when_access_control_goes_off_though_its_sender_never_stalls() {
    edge::testing::edge()
        .block_on(async {
            let (taken, seen) = (counter(), Arc::new(Seen::default()));
            let mut source = Endless {
                taken: Arc::clone(&taken),
                pieces: None,
            };
            let mut closing = ending(&taken, 3, Some(REFUSED));
            let (pumped, _) = pump(Recorder::<true>::new(&seen), &mut source, &mut closing).await;
            assert!(matches!(pumped, Pumped::Ends(Some(failure)) if failure.message == REFUSED));
            assert_eq!(taken.load(Ordering::SeqCst), 3, "the node read on");
            assert!(!seen.finished.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn a_piece_the_core_is_slow_to_take_does_not_hold_the_end_of_the_stream() {
    edge::testing::edge()
        .block_on(async {
            let (taken, seen) = (counter(), Arc::new(Seen::default()));
            let mut source = Endless {
                taken: Arc::clone(&taken),
                pieces: None,
            };
            let mut closing = ending(&seen.pushed, 1, None);
            let sink = Recorder::<false> {
                hold_pushes: true,
                ..Recorder::new(&seen)
            };
            let (pumped, reached) = pump(sink, &mut source, &mut closing).await;
            assert!(matches!(pumped, Pumped::Ends(None)));
            assert!(reached, "the held piece was handed over");
            assert!(seen.aborted.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn a_sink_that_stopped_is_heard_before_the_sender_is_read_again() {
    edge::testing::edge()
        .block_on(async {
            let (taken, seen) = (counter(), Arc::new(Seen::default()));
            let mut source = Endless {
                taken: Arc::clone(&taken),
                pieces: None,
            };
            let mut closing = ending(&counter(), usize::MAX, None);
            let sink = Recorder::<false> {
                stopped: Some(Failure::new(400, "the import stopped")),
                ..Recorder::new(&seen)
            };
            let (pumped, _) = pump(sink, &mut source, &mut closing).await;
            assert!(matches!(pumped, Pumped::Failed(failure) if failure.status == 400));
            assert_eq!(taken.load(Ordering::SeqCst), 0, "the node read on");
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_end_message_does_not_outrun_what_ended_the_stream_before_it() {
    edge::testing::edge()
        .block_on(async {
            let (taken, seen) = (counter(), Arc::new(Seen::default()));
            let mut source = Endless {
                taken: Arc::clone(&taken),
                pieces: Some(0),
            };
            // Ready as the end message is read, after the loop has looked.
            let mut closing = ending(&taken, 1, Some(EXPIRED));
            let (pumped, _) = pump(Recorder::<false>::new(&seen), &mut source, &mut closing).await;
            assert!(expired(&pumped));
            assert!(
                !seen.finished.load(Ordering::SeqCst),
                "an import was recorded"
            );
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_import_whose_end_arrived_runs_to_its_answer_and_a_chain_is_cut() {
    edge::testing::edge()
        .block_on(async {
            for (cut, whole) in [(false, true), (true, false)] {
                let (taken, seen) = (counter(), Arc::new(Seen::default()));
                let mut source = Endless {
                    taken,
                    pieces: Some(0),
                };
                // The end comes once the last piece is being committed.
                let mut closing = ending(&seen.finishing, 1, Some(EXPIRED));
                let pumped = match cut {
                    false => pump(Recorder::<false>::new(&seen), &mut source, &mut closing).await,
                    true => pump(Recorder::<true>::new(&seen), &mut source, &mut closing).await,
                };
                assert_eq!(matches!(pumped.0, Pumped::Whole(())), whole);
                assert_eq!(seen.finished.load(Ordering::SeqCst), whole);
            }
        })
        .unwrap()
}

/// An export's file: its pieces, then its end, or the failure it ends with.
struct File {
    pieces: VecDeque<Vec<u8>>,
    ends_with: Option<Failure>,
    /// Bumped when the file is over.
    over: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Drop for File {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

impl Pieces for File {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        if let Some(piece) = self.pieces.pop_front() {
            return Ok(Some(piece));
        }
        self.over.fetch_add(1, Ordering::SeqCst);
        match self.ends_with.take() {
            Some(failure) => Err(failure),
            None => Ok(None),
        }
    }
}

/// The frames written, and what the stream held when a refusal began.
struct Frames {
    chunks: Arc<AtomicUsize>,
    ended: Arc<AtomicBool>,
    refused: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
    /// A refusal the peer never reads: it is not written.
    stuck: bool,
    /// A frame the peer takes once this is set; none is taken before.
    gate: Option<Arc<AtomicBool>>,
}

impl Out for Frames {
    async fn chunk(&mut self, _part: &[u8]) -> Result<(), Dropped> {
        if let Some(gate) = &self.gate {
            poll_fn(|cx| match gate.load(Ordering::SeqCst) {
                true => Poll::Ready(()),
                false => {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            })
            .await;
        }
        self.chunks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn end(&mut self) -> Result<(), Dropped> {
        self.ended.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn refuse(&mut self, _failure: Failure) -> Result<(), Dropped> {
        assert!(
            self.dropped.load(Ordering::SeqCst),
            "the snapshot was held while the refusal was written"
        );
        self.refused.store(true, Ordering::SeqCst);
        if self.stuck {
            pending::<()>().await;
        }
        Ok(())
    }
}

fn file(pieces: Vec<Vec<u8>>, ends_with: Option<Failure>) -> (File, Frames) {
    let dropped = Arc::new(AtomicBool::new(false));
    let file = File {
        pieces: pieces.into(),
        ends_with,
        over: counter(),
        dropped: Arc::clone(&dropped),
    };
    let frames = Frames {
        chunks: counter(),
        ended: Arc::default(),
        refused: Arc::default(),
        dropped,
        stuck: false,
        gate: None,
    };
    (file, frames)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_whose_pages_are_always_ready_ends_with_its_token() {
    edge::testing::edge()
        .block_on(async {
            let (file, mut frames) = file(vec![vec![1]; 100], None);
            let mut closing = ending(&frames.chunks, 5, Some(EXPIRED));
            export(file, &mut frames, &mut closing, pending::<()>())
                .await
                .unwrap();
            assert_eq!(frames.chunks.load(Ordering::SeqCst), 5, "the node wrote on");
            assert!(!frames.ended.load(Ordering::SeqCst));
            assert!(frames.refused.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn the_end_of_a_stream_is_seen_between_the_frames_of_one_piece() {
    edge::testing::edge()
        .block_on(async {
            let (file, mut frames) = file(vec![vec![7; 3 * CHUNK]], None);
            let mut closing = ending(&frames.chunks, 1, None);
            export(file, &mut frames, &mut closing, pending::<()>())
                .await
                .unwrap();
            assert_eq!(frames.chunks.load(Ordering::SeqCst), 1);
            assert!(!frames.ended.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_is_given_back_before_a_refusal_is_written_to_a_peer_that_reads_nothing() {
    edge::testing::edge()
        .block_on(async {
            // The core failed, the node access control went off, the file's end
            // was overtaken: each refusal is written after the snapshot is gone,
            // and a peer that never reads it holds only the refusal.
            for case in 0..3 {
                let failure = (case == 0).then(|| Failure::new(500, "the export failed"));
                let (file, mut frames) = file(vec![vec![1]], failure);
                frames.stuck = true;
                let over = Arc::clone(&file.over);
                let mut closing = match case {
                    0 => ending(&counter(), usize::MAX, None),
                    1 => ending(&frames.chunks, 1, Some(REFUSED)),
                    _ => ending(&over, 1, Some(REFUSED)),
                };
                let refused = Arc::clone(&frames.refused);
                let written = export(file, &mut frames, &mut closing, pending::<()>());
                assert!(written.now_or_never().is_none(), "case {case} finished");
                assert!(
                    refused.load(Ordering::SeqCst),
                    "case {case} wrote no refusal"
                );
            }
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn a_file_the_core_cut_is_an_error_and_never_an_end() {
    edge::testing::edge()
        .block_on(async {
            let (file, mut frames) = file(vec![vec![1]], Some(Failure::new(500, "stopped")));
            let mut closing = ending(&counter(), usize::MAX, None);
            export(file, &mut frames, &mut closing, pending::<()>())
                .await
                .unwrap();
            assert!(frames.refused.load(Ordering::SeqCst));
            assert!(!frames.ended.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_end_the_nodes_stop_overtook_is_not_written_and_a_caller_that_left_is_not_told() {
    edge::testing::edge()
        .block_on(async {
            let (file, mut frames) = file(vec![vec![1]], None);
            let over = Arc::clone(&file.over);
            // The node stops as the core says the file is whole.
            let mut closing = ending(&over, 1, None);
            export(file, &mut frames, &mut closing, pending::<()>())
                .await
                .unwrap();
            assert!(!frames.ended.load(Ordering::SeqCst));

            let (file, mut frames) = file_of_one();
            let mut closing = ending(&counter(), usize::MAX, None);
            export(file, &mut frames, &mut closing, std::future::ready(()))
                .await
                .unwrap();
            assert_eq!(frames.chunks.load(Ordering::SeqCst), 0);
            assert!(!frames.refused.load(Ordering::SeqCst));
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn a_node_that_stops_or_a_caller_that_leaves_drops_an_export_whose_peer_takes_no_frame() {
    edge::testing::edge()
        .block_on(async {
            for caller_leaves in [false, true] {
                let (file, mut frames) = file(vec![vec![1]; 3], None);
                frames.gate = Some(Arc::default());
                let dropped = Arc::clone(&file.dropped);
                let trigger = counter();
                let mut closing = match caller_leaves {
                    true => ending(&counter(), usize::MAX, None),
                    false => ending(&trigger, 1, None),
                };
                let gone = Arc::clone(&trigger);
                let leaving =
                    poll_fn(
                        move |cx| match caller_leaves && gone.load(Ordering::SeqCst) > 0 {
                            true => Poll::Ready(()),
                            false => {
                                cx.waker().wake_by_ref();
                                Poll::Pending
                            }
                        },
                    );
                let (refused, ended) = (Arc::clone(&frames.refused), Arc::clone(&frames.ended));
                let mut run = pin!(export(file, &mut frames, &mut closing, leaving));
                assert!(run.as_mut().now_or_never().is_none(), "the frame was taken");
                assert!(!dropped.load(Ordering::SeqCst));
                trigger.store(1, Ordering::SeqCst);
                // Neither waits for the frame, and neither writes a refusal.
                run.await.unwrap();
                assert!(dropped.load(Ordering::SeqCst), "the export was held");
                assert!(!refused.load(Ordering::SeqCst));
                assert!(!ended.load(Ordering::SeqCst));
            }
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_end_with_a_reason_drops_the_export_at_once_and_writes_its_refusal_after_the_frame() {
    edge::testing::edge()
        .block_on(async {
            let (file, mut frames) = file(vec![vec![1]; 3], None);
            let gate = Arc::new(AtomicBool::new(false));
            frames.gate = Some(Arc::clone(&gate));
            let dropped = Arc::clone(&file.dropped);
            let trigger = counter();
            let mut closing = ending(&trigger, 1, Some(EXPIRED));
            let (chunks, refused) = (Arc::clone(&frames.chunks), Arc::clone(&frames.refused));
            let mut run = pin!(export(file, &mut frames, &mut closing, pending::<()>()));
            assert!(run.as_mut().now_or_never().is_none());
            trigger.store(1, Ordering::SeqCst);
            // The frame is still going: the export is given back, nothing is refused yet.
            assert!(run.as_mut().now_or_never().is_none());
            assert!(dropped.load(Ordering::SeqCst), "the export was held");
            gate.store(true, Ordering::SeqCst);
            run.await.unwrap();
            assert_eq!(chunks.load(Ordering::SeqCst), 1, "the frame finished");
            assert!(refused.load(Ordering::SeqCst));
        })
        .unwrap()
}

fn file_of_one() -> (File, Frames) {
    file(vec![vec![1]], None)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn what_ends_a_stream_is_taken_before_work_that_is_ready() {
    edge::testing::edge()
        .block_on(async {
            let first = prefer(std::future::ready(1), std::future::ready(2)).await;
            assert!(matches!(first, Either::Left(1)));
        })
        .unwrap()
}
