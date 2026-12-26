//! A client-signing stream as the core's transport: the target's frames out,
//! the caller's frames in. The core's session runs on it as it runs on the HTTP
//! WebSocket, and the stream is the session.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{ready, Context, Poll};

use db::stream::signing::{Inbound, ServerFrame, SessionStart, WaveAnswer};
use db::stream::FrameError as SessionFrameError;
use defra_pinc::{ProtocolRecvStream, ProtocolSendStream};
use futures::stream::BoxStream;
use futures::{Sink, StreamExt};
use query::txn::WriteOutcome;
use serde_bytes::ByteBuf;

use super::writing::{finish, write, write_answer, Dropped};
use crate::rpc::dispatch::answered;
use crate::rpc::frame::{Failure, FrameError, Reader, Reply};
use crate::rpc::places::Place;
use crate::rpc::sign_wire::{Ask, Wave};

/// What a caller's message may hold besides its signatures: the wave's number
/// and the names of the fields.
const ANSWER_FIXED: usize = 256;

/// What each signature of an answer may take: an Ed25519 signature is 64
/// bytes, which is 66 in CBOR, and the rest is slack.
const PER_BLOCK: usize = 72;

/// What crossed the stream, for the end of a session that has no frame of its
/// own to tell it.
#[derive(Default)]
pub(super) struct Seen {
    waves: AtomicUsize,
    answers: AtomicUsize,
    /// The blocks of the wave that is waiting for its answer; 0 when none is.
    open_blocks: AtomicUsize,
    /// The number of the wave sent last.
    open_wave: AtomicU64,
    /// The size of a message too large to cross the stream, in either
    /// direction, and the bound it met; 0 when there was none.
    too_large: AtomicUsize,
    bound: AtomicUsize,
    /// The result, or its failure, was handed to the stream.
    answered: AtomicBool,
}

impl Seen {
    /// The size of the message too large to cross, and the bound it met.
    pub(super) fn too_large(&self) -> Option<(usize, usize)> {
        let size = Some(self.too_large.load(Ordering::Relaxed)).filter(|size| *size > 0)?;
        Some((size, self.bound.load(Ordering::Relaxed)))
    }

    fn note_too_large(&self, size: usize, bound: usize) {
        self.bound.store(bound, Ordering::Relaxed);
        self.too_large.store(size, Ordering::Relaxed);
    }

    /// Counts a wave about to be written: from then on the caller may sign it.
    pub(super) fn note_wave(&self, wave: u64, blocks: usize) {
        self.waves.fetch_add(1, Ordering::Relaxed);
        self.open_blocks.store(blocks, Ordering::Relaxed);
        self.open_wave.store(wave, Ordering::Relaxed);
    }

    pub(super) fn answered(&self) -> bool {
        self.answered.load(Ordering::Relaxed)
    }

    /// The most a message from the caller may hold now: an answer to the wave
    /// that is open, which takes a signature for each of its blocks, or, with
    /// none open, only what any answer holds. A hostile caller cannot make
    /// the node read or decode more than that.
    fn allowance(&self) -> usize {
        ANSWER_FIXED + PER_BLOCK * self.open_blocks.load(Ordering::Relaxed)
    }

    /// What a session cut now left of the write. While a wave is open, or none
    /// was sent, the mutation could not commit; once every wave sent was
    /// answered it may have.
    pub(super) fn outcome(&self) -> WriteOutcome {
        let (sent, answered) = (
            self.waves.load(Ordering::Relaxed),
            self.answers.load(Ordering::Relaxed),
        );
        match sent == 0 || sent > answered {
            true => WriteOutcome::Aborted,
            false => WriteOutcome::Indeterminate,
        }
    }
}

/// The frames the session sends, written to `send`. A wave larger than one
/// message is refused as too large and never cut; the result is the last frame
/// and ends the stream. The session's `place` among the node's signing
/// sessions goes back before the result is written, which a peer that reads
/// slowly may hold for a minute: the session has done its work by then.
pub(super) fn sink<'a>(
    edge: &'a edge::Edge,
    send: &'a mut ProtocolSendStream,
    seen: &'a Seen,
    place: Option<Place>,
) -> Pin<Box<dyn Sink<ServerFrame, Error = SessionFrameError> + Send + 'a>> {
    Box::pin(Frames {
        edge,
        seen,
        place,
        idle: Some(send),
        writing: None,
    })
}

/// The write of one frame, which hands the stream back with how it went.
type Writing<'a> = Pin<
    Box<
        dyn Future<Output = (&'a mut ProtocolSendStream, Result<(), SessionFrameError>)>
            + Send
            + 'a,
    >,
>;

/// The sink of [`sink`]. It keeps the stream through a failed write, which the
/// core meets with one more frame, so that a frame too large is told.
struct Frames<'a> {
    edge: &'a edge::Edge,
    seen: &'a Seen,
    /// The session's place, until the result is handed to its write.
    place: Option<Place>,
    /// The stream, while no write holds it.
    idle: Option<&'a mut ProtocolSendStream>,
    writing: Option<Writing<'a>>,
}

impl Sink<ServerFrame> for Frames<'_> {
    type Error = SessionFrameError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.poll_flush(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, frame: ServerFrame) -> Result<(), Self::Error> {
        let Some(send) = self.idle.take() else {
            return Err(SessionFrameError::Connection(
                "a frame was sent before the last one was written".into(),
            ));
        };
        let (edge, seen) = (self.edge, self.seen);
        let place = match frame {
            ServerFrame::Response(_) => self.place.take(),
            _ => None,
        };
        self.writing = Some(Box::pin(async move {
            let result = emit(edge, send, seen, frame, place).await;
            (send, result)
        }));
        Ok(())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let Some(writing) = self.writing.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        let (send, result) = ready!(writing.as_mut().poll(cx));
        self.writing = None;
        self.idle = Some(send);
        Poll::Ready(result)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.poll_flush(cx)
    }
}

async fn emit(
    edge: &edge::Edge,
    send: &mut ProtocolSendStream,
    seen: &Seen,
    frame: ServerFrame,
    place: Option<Place>,
) -> Result<(), SessionFrameError> {
    match frame {
        ServerFrame::Wave { wave, blocks } => {
            // Counted before it is written.
            seen.note_wave(wave, blocks.len());
            let blocks = blocks
                .iter()
                .map(|block| ByteBuf::from(block.to_vec()))
                .collect();
            match write(edge, send, &Reply::Wave(Wave { wave, blocks })).await {
                Ok(()) => Ok(()),
                Err(Dropped::Frame(FrameError::TooLarge(size, bound))) => {
                    seen.note_too_large(size, bound);
                    Err(SessionFrameError::TooLarge)
                }
                Err(error) => Err(SessionFrameError::Connection(error.to_string())),
            }
        }
        ServerFrame::Response(response) => {
            drop(place);
            seen.answered.store(true, Ordering::Relaxed);
            let sent = match answered(response, true) {
                Ok(body) => write_answer(edge, send, body).await,
                Err(failure) => {
                    let failure = Failure {
                        outcome: failure.outcome.or(Some(after_signing(&failure))),
                        ..failure
                    };
                    write(edge, send, &Reply::Error(failure)).await
                }
            };
            match sent {
                Ok(()) => finish(edge, send).await,
                Err(error) => Err(error),
            }
            .map_err(|error| SessionFrameError::Connection(error.to_string()))
        }
        // The caller is told why, once the session has ended.
        ServerFrame::MessageTooLarge => Ok(()),
    }
}

/// What the write came to when its result is refused: only the serving rule
/// (403), asked again at the commit, rules the commit out. Any other refusal
/// came after the commit, which may have happened.
fn after_signing(failure: &Failure) -> WriteOutcome {
    match failure.status {
        403 => WriteOutcome::Aborted,
        _ => WriteOutcome::Indeterminate,
    }
}

/// The frames the caller sends: its call's start first, then each answer. A
/// message that is no answer is a malformed one, which refuses the write; one
/// too large to read, or too large for the wave that is open, ends the frames,
/// as does a caller that leaves.
pub(super) fn inbound<'a>(
    recv: &'a mut ProtocolRecvStream,
    seen: &'a Seen,
    start: SessionStart,
) -> BoxStream<'a, Inbound> {
    let first = futures::stream::once(std::future::ready(Inbound::Start(start)));
    let answers = futures::stream::unfold(
        (Reader::new(recv), false),
        move |(mut reader, over)| async move {
            if over {
                return None;
            }
            match reader.read_within::<Ask>(|| seen.allowance()).await {
                Ok(Ask::Signatures(answer)) => {
                    let blocks = seen.open_blocks.swap(0, Ordering::Relaxed);
                    // Counted before anything is built from them: a signature
                    // for no block is a message the session refuses as it is.
                    if answer.signatures.len() > blocks {
                        let reason = format!(
                            "an answer holds {} signatures for a wave of {blocks} blocks",
                            answer.signatures.len()
                        );
                        return Some((Inbound::Malformed(reason), (reader, false)));
                    }
                    // Only an answer the core can take as valid may leave the
                    // write possible. One for another wave or with a signature
                    // missing is refused, and with it the write; a bad
                    // signature cannot be told here, so it is counted.
                    let valid = blocks > 0
                        && answer.signatures.len() == blocks
                        && answer.wave == seen.open_wave.load(Ordering::Relaxed);
                    if valid {
                        seen.answers.fetch_add(1, Ordering::Relaxed);
                    }
                    let signatures = answer.signatures.iter().map(hex::encode).collect();
                    let answer = WaveAnswer {
                        wave: answer.wave,
                        signatures,
                    };
                    Some((Inbound::Signatures(answer), (reader, false)))
                }
                Ok(Ask::Chunk(_) | Ask::End) => Some((
                    Inbound::Malformed("an upload message on a signing stream".into()),
                    (reader, false),
                )),
                Err(FrameError::Codec(error)) => {
                    // The core refuses the session on it, so what follows
                    // answers nothing.
                    seen.open_blocks.store(0, Ordering::Relaxed);
                    Some((Inbound::Malformed(error.to_string()), (reader, false)))
                }
                Err(error @ FrameError::TooLarge(size, bound)) => {
                    seen.note_too_large(size, bound);
                    Some((Inbound::Unreadable(error.to_string()), (reader, true)))
                }
                // The caller's half ended or the stream was cut.
                Err(FrameError::Stream(_)) => None,
            }
        },
    );
    first.chain(answers).boxed()
}

#[cfg(test)]
#[path = "sign_transport_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sign_answers_tests.rs"]
mod answer_tests;
