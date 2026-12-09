//! A send half's writes ahead of their answers: a handler's half returns
//! once a write is queued, within its bounds, and a failure among its
//! queued writes is what its finish reports. The test plays the pump.

use futures::FutureExt;

use super::run;
use crate::protocol_stream::{send_half, SendOp, HANDLER_SEND_AHEAD};
use crate::Error;
use crate::RESET_CANCELLED;

fn cancelled() -> Error {
    Error::StreamReset {
        code: RESET_CANCELLED,
        source: pinc::Error::new(pinc::ErrorKind::Reset(RESET_CANCELLED), "cancelled"),
    }
}

/// A handler's write returns before the pump answered it, and one that
/// would leave more than the limit unanswered waits for an answer first.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_handler_write_returns_once_queued_within_its_byte_bound() {
    run(async {
        let (mut half, pump) = send_half(HANDLER_SEND_AHEAD);
        half.write_vec(vec![0; HANDLER_SEND_AHEAD / 2])
            .now_or_never()
            .expect("a write within the bound returns once queued")
            .unwrap();
        let mut over = Box::pin(half.write_vec(vec![0; HANDLER_SEND_AHEAD]));
        assert!(
            over.as_mut().now_or_never().is_none(),
            "a write past the bound returned before any answer"
        );
        pump.done.send(Ok(())).await.unwrap();
        over.await.unwrap();
    });
}

/// A handler's half leaves at most four ops unanswered, so its pump never
/// waits to hand back an answer.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_handler_half_leaves_at_most_four_ops_unanswered() {
    run(async {
        let (mut half, mut pump) = send_half(HANDLER_SEND_AHEAD);
        for _ in 0..4 {
            half.write_all(b"x")
                .now_or_never()
                .expect("a small write returns once queued")
                .unwrap();
            assert!(matches!(pump.ops.recv().await, Some(SendOp::Write(_))));
        }
        let mut fifth = Box::pin(half.write_all(b"x"));
        assert!(
            fifth.as_mut().now_or_never().is_none(),
            "a fifth op went out with four unanswered"
        );
        pump.done.send(Ok(())).await.unwrap();
        fifth.await.unwrap();
    });
}

/// An opener's half has no send-ahead: each write returns once the stream
/// took it.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn an_opener_write_waits_for_its_own_answer() {
    run(async {
        let (mut half, pump) = send_half(0);
        let mut write = Box::pin(half.write_all(b"x"));
        assert!(
            write.as_mut().now_or_never().is_none(),
            "an opener's write returned before it landed"
        );
        pump.done.send(Ok(())).await.unwrap();
        write.await.unwrap();
    });
}

/// A write queued ahead fails at the pump while the finish waits: the
/// finish reports that failure rather than reading as delivered.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_queued_write_that_fails_fails_the_finish_waiting_on_it() {
    run(async {
        let (mut half, mut pump) = send_half(HANDLER_SEND_AHEAD);
        half.write_all(b"reply").now_or_never().unwrap().unwrap();
        let mut finish = Box::pin(half.finish());
        assert!(finish.as_mut().now_or_never().is_none());
        assert!(matches!(pump.ops.recv().await, Some(SendOp::Write(_))));
        pump.done.send(Err(cancelled())).await.unwrap();
        drop(pump);
        let finished = finish.await;
        assert!(
            matches!(
                finished,
                Err(Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "the finish read {finished:?}"
        );
    });
}

/// A write queued ahead fails and its pump is gone before the finish is
/// sent: the finish reports the failure that ended the pump, not only that
/// the stream closed.
#[test]
#[mantra_macros::req_test("defra.stream_protocols.handler_thread")]
fn a_finish_after_the_pump_failed_reports_why() {
    run(async {
        let (mut half, mut pump) = send_half(HANDLER_SEND_AHEAD);
        half.write_all(b"reply").now_or_never().unwrap().unwrap();
        assert!(matches!(pump.ops.recv().await, Some(SendOp::Write(_))));
        pump.done.send(Err(cancelled())).await.unwrap();
        drop(pump);
        let finished = half.finish().await;
        assert!(
            matches!(
                finished,
                Err(Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                })
            ),
            "the finish read {finished:?}"
        );
    });
}
