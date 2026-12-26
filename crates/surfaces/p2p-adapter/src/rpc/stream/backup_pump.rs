//! The loops of the block backup streams, apart from the streams they run
//! on, so a test can drive them with a sender that never stalls. What ends a
//! stream (`proofs/tla/P2pRpcBackup.tla`) is polled before any work, in every
//! wait: work that is always ready, such as buffered messages or a full page,
//! never keeps a stream open past its end. Each loop drops what it holds, the
//! core's export or upload and the spool, before it writes a refusal, since a
//! peer that reads nothing can hold that write for a long time. The export's
//! worker lets go of its snapshot at its next step, which may follow it.

use std::future::Future;
use std::pin::{pin, Pin};

use futures::future::{select, Either, FutureExt};

use super::writing::Dropped;
use crate::rpc::frame::{Failure, CHUNK};

/// What ends a stream before its caller leaves, once it does: `None` when the
/// node stops, the reason otherwise.
pub(super) type Closing<'a> = Pin<Box<dyn Future<Output = Option<Failure>> + Send + 'a>>;

/// The next message of an upload.
pub(super) enum Piece {
    Chunk(Vec<u8>),
    End,
}

/// Why no next message came.
pub(super) enum Lost {
    /// The caller's half was reset: there is no one to tell.
    Gone,
    Failed(Failure),
}

/// What an upload reads its messages from.
pub(super) trait Source: Send {
    fn next(&mut self) -> impl Future<Output = Result<Piece, Lost>> + Send;
}

/// Where an upload's pieces go: the core's import, or the spool of an
/// incremental export's parent chain.
pub(super) trait Sink: Send {
    type Done: Send;

    /// Whether the end of the stream may cut [`Self::finish`]. An import's
    /// finish may be committing, so it runs to its answer.
    const CUTTABLE_FINISH: bool;

    fn push(&mut self, bytes: Vec<u8>) -> impl Future<Output = Result<(), Failure>> + Send;

    /// Ready once the sink stopped taking pieces by itself.
    fn stopped(&mut self) -> impl Future<Output = Failure> + Send;

    /// Whether a piece has gone to the core.
    fn reached(&self) -> bool;

    fn finish(self) -> impl Future<Output = Result<Self::Done, Failure>> + Send;

    /// Stops the sink where it stands, and waits until it is settled.
    fn abort(self) -> impl Future<Output = ()> + Send;
}

/// How an upload came to its end.
pub(super) enum Pumped<T> {
    Whole(T),
    Failed(Failure),
    Gone,
    Ends(Option<Failure>),
}

/// Whichever of `first` and `second` is ready first, `first` when both are;
/// the other is dropped where it stands.
pub(super) async fn prefer<A, B>(first: A, second: B) -> Either<A::Output, B::Output>
where
    A: Future,
    B: Future,
{
    match select(pin!(first), pin!(second)).await {
        Either::Left((done, _)) => Either::Left(done),
        Either::Right((done, _)) => Either::Right(done),
    }
}

/// Takes the messages of an upload into `sink` until it is whole, whatever
/// ends first. The second value is whether a piece went to the core.
pub(super) async fn pump<S, C>(
    mut sink: S,
    source: &mut C,
    closing: &mut Closing<'_>,
) -> (Pumped<S::Done>, bool)
where
    S: Sink,
    C: Source,
{
    loop {
        let arrived = prefer(closing.as_mut(), prefer(sink.stopped(), source.next())).await;
        let reached = sink.reached();
        match arrived {
            Either::Left(reason) => {
                sink.abort().await;
                return (Pumped::Ends(reason), reached);
            }
            Either::Right(Either::Left(failure)) => {
                sink.abort().await;
                return (Pumped::Failed(failure), reached);
            }
            Either::Right(Either::Right(Ok(Piece::Chunk(bytes)))) => {
                match prefer(closing.as_mut(), sink.push(bytes)).await {
                    Either::Right(Ok(())) => {}
                    Either::Right(Err(failure)) => {
                        let reached = sink.reached();
                        sink.abort().await;
                        return (Pumped::Failed(failure), reached);
                    }
                    Either::Left(reason) => {
                        let reached = sink.reached();
                        sink.abort().await;
                        return (Pumped::Ends(reason), reached);
                    }
                }
            }
            Either::Right(Either::Right(Ok(Piece::End))) => {
                // A last look: what ended the stream before the end message
                // arrived is not forgotten for the message having arrived.
                if let Some(reason) = closing.as_mut().now_or_never() {
                    sink.abort().await;
                    return (Pumped::Ends(reason), reached);
                }
                let finished = match S::CUTTABLE_FINISH {
                    true => match prefer(closing.as_mut(), sink.finish()).await {
                        Either::Left(reason) => return (Pumped::Ends(reason), reached),
                        Either::Right(finished) => finished,
                    },
                    false => sink.finish().await,
                };
                return match finished {
                    Ok(done) => (Pumped::Whole(done), reached),
                    Err(failure) => (Pumped::Failed(failure), reached),
                };
            }
            Either::Right(Either::Right(Err(Lost::Gone))) => {
                sink.abort().await;
                return (Pumped::Gone, reached);
            }
            Either::Right(Either::Right(Err(Lost::Failed(failure)))) => {
                sink.abort().await;
                return (Pumped::Failed(failure), reached);
            }
        }
    }
}

/// What an export reads its pieces from: the core's stream. An error ends the
/// file early; `None` is the file whole, and is never given for a file that
/// was cut.
pub(super) trait Pieces: Send {
    fn next(&mut self) -> impl Future<Output = Result<Option<Vec<u8>>, Failure>> + Send;
}

/// Where an export's frames go.
pub(super) trait Out: Send {
    fn chunk(&mut self, part: &[u8]) -> impl Future<Output = Result<(), Dropped>> + Send;

    /// The end of a whole file, and the end of the stream.
    fn end(&mut self) -> impl Future<Output = Result<(), Dropped>> + Send;

    /// The failure that ends the stream.
    fn refuse(&mut self, failure: Failure) -> impl Future<Output = Result<(), Dropped>> + Send;
}

/// Writes the file `pieces` gives to `out`, in frames of at most [`CHUNK`],
/// until it is whole, whatever ends first. `left` is ready once the caller has
/// left: an export reads nothing from its caller, so whatever it sends, or
/// closing its half, is leaving. The stream's end between two frames of one
/// piece is seen, and the file's end is written only for a file the core said
/// is whole and no end overtook.
///
/// The core's export, and with it the place it holds among the node's backups,
/// is dropped the moment the stream ends, before any refusal is written, and a
/// frame a peer is slow to take does not hold it:
/// when the node stops or the caller leaves, the stream is dropped with the
/// frame; an end with a reason lets the frame finish, so the refusal follows a
/// whole frame.
pub(super) async fn export<P, O, L>(
    pieces: P,
    out: &mut O,
    closing: &mut Closing<'_>,
    left: L,
) -> Result<(), Dropped>
where
    P: Pieces,
    O: Out,
    L: Future,
{
    let mut left = pin!(left);
    let mut pieces = Some(pieces);
    while let Some(core) = pieces.as_mut() {
        let next = prefer(closing.as_mut(), prefer(left.as_mut(), core.next())).await;
        match next {
            Either::Left(reason) => {
                drop(pieces.take());
                return ended(out, reason).await;
            }
            Either::Right(Either::Left(_)) => return Ok(()),
            Either::Right(Either::Right(Err(failure))) => {
                drop(pieces.take());
                return out.refuse(failure).await;
            }
            Either::Right(Either::Right(Ok(None))) => {
                drop(pieces.take());
                if let Some(reason) = closing.as_mut().now_or_never() {
                    return ended(out, reason).await;
                }
                return out.end().await;
            }
            Either::Right(Either::Right(Ok(Some(piece)))) => {
                for part in piece.chunks(CHUNK) {
                    match frame(out, part, closing, left.as_mut(), &mut pieces).await? {
                        Framed::Written => {}
                        Framed::Over(reason) => return ended(out, reason).await,
                    }
                }
            }
        }
    }
    Ok(())
}

/// How the write of one frame came out.
enum Framed {
    Written,
    /// The stream ended, for this reason, and the core's export is dropped.
    Over(Option<Failure>),
}

/// Writes one frame of an export, unless the stream ends first. When the node
/// stops or the caller leaves it is not finished.
async fn frame<O, L, P>(
    out: &mut O,
    part: &[u8],
    closing: &mut Closing<'_>,
    left: Pin<&mut L>,
    pieces: &mut Option<P>,
) -> Result<Framed, Dropped>
where
    O: Out,
    L: Future,
{
    if let Some(reason) = closing.as_mut().now_or_never() {
        *pieces = None;
        return Ok(Framed::Over(reason));
    }
    let mut writing = pin!(out.chunk(part));
    match prefer(closing.as_mut(), prefer(left, writing.as_mut())).await {
        Either::Right(Either::Right(written)) => written.map(|()| Framed::Written),
        Either::Right(Either::Left(_)) | Either::Left(None) => {
            *pieces = None;
            Ok(Framed::Over(None))
        }
        Either::Left(Some(reason)) => {
            *pieces = None;
            writing.await?;
            Ok(Framed::Over(Some(reason)))
        }
    }
}

/// Ends the stream for `reason`, or drops it when the node stops.
pub(super) async fn ended<O>(out: &mut O, reason: Option<Failure>) -> Result<(), Dropped>
where
    O: Out,
{
    match reason {
        Some(failure) => out.refuse(failure).await,
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "backup_pump_tests.rs"]
mod tests;
