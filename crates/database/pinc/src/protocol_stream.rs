//! The two halves of an embedder protocol's stream.
//!
//! A pinc stream cannot leave the endpoint's thread, and an embedder's code
//! runs anywhere, so each half is a `Send` handle over a bounded channel to a
//! pump on the endpoint's thread that owns the pinc half. Dropping a send half
//! before it is finished resets the stream, so a reply cut short never reads
//! as a whole one; dropping a receive half stops the stream. Each half
//! signals its pump when it is dropped, so this holds while the pump waits
//! on the peer: a send pump blocked writing to a peer that does not read is
//! reset the moment its half goes, as at a handler's deadline. The node can
//! also reset both pumps itself through `StreamCancel`, without waiting for
//! the handler: a handler blocked in synchronous code cannot drop its halves.
//! The receive pump stops the upload half before the send pump resets the
//! reply half, so an opener that sees the reset has seen the stop.
//! A handler's own [`ProtocolSendStream::reset`] or
//! [`ProtocolRecvStream::stop`] ends only the half it is called on.
//!
//! A handler that returns stops the stream's receive half with
//! [`STOP_HANDLED`], and only that stop lets the opener's finish hold: a
//! stream cancelled at its deadline stops with [`RESET_CANCELLED`], which
//! fails a finish that meets it, so data the handler never took does not
//! read as delivered.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use futures::FutureExt;
use pinc::{Hosted, RecvStream, SendStream};

use p2p::rt::{mpsc, oneshot};

use super::{Error, Result};

/// Code a protocol stream is reset or stopped with when its half is dropped
/// before it was finished: the handler or the opener gave up, or the node
/// cancelled the stream at its deadline, on a closed connection or at
/// shutdown.
pub const RESET_CANCELLED: u64 = 7;

/// Code the serving node stops a protocol stream with when its handler
/// returned before reading to the end: the handler took what it needed. An
/// opener's finish that meets this stop holds; a write after it fails with
/// [`Error::StreamReset`] and this code.
pub const STOP_HANDLED: u64 = 8;

/// The first stream code applications may use. Codes below it belong to Defra
/// and pinc, so an application code cannot be mistaken for a node refusal,
/// cancellation or handler return.
pub const APP_CODE_MIN: u64 = 16;

/// The largest stream code applications may use: pinc encodes a code as a
/// varint below 2^63 and cannot put a larger one on the wire.
pub const APP_CODE_MAX: u64 = (1 << 63) - 1;

/// Ops a send half may have waiting for its pump, and so the most whose
/// answer it may leave unread: the pump never waits to hand back an answer.
const SEND_QUEUE: usize = 4;
/// Bytes a handler's send half may have handed to its pump without hearing
/// back. A write within it returns once queued, so a handler's reply costs
/// no wait on the endpoint's thread per write. An opener's half has none:
/// each of its writes returns once the stream took it.
pub(super) const HANDLER_SEND_AHEAD: usize = 256 * 1024;
/// Chunks a receive half may have waiting to be read.
const RECV_QUEUE: usize = 4;
/// The most bytes a receive pump gathers into one chunk from what its stream
/// already holds.
pub(super) const RECV_GATHER: usize = 64 * 1024;

/// What a send half asks of its pump.
pub(crate) enum SendOp {
    Write(Vec<u8>),
    Finish,
}

/// What the pump of a send half holds: the ops to run, where each answer
/// goes, and the signal that the half was dropped.
pub(crate) struct SendPumpEnd {
    pub(crate) ops: mpsc::Receiver<SendOp>,
    pub(crate) done: mpsc::Sender<Result<()>>,
    pub(crate) dropped: oneshot::Receiver<()>,
    pub(crate) reset: oneshot::Receiver<u64>,
    pub(crate) reset_done: oneshot::Sender<()>,
}

/// A send half that may leave up to `send_ahead` bytes of writes
/// unanswered, and the end its pump holds.
#[cfg(test)]
pub(crate) fn send_half(send_ahead: usize) -> (ProtocolSendStream, SendPumpEnd) {
    send_half_with_end(send_ahead, None)
}

fn send_half_with_end(
    send_ahead: usize,
    end: Option<Arc<OpenerEnd>>,
) -> (ProtocolSendStream, SendPumpEnd) {
    let (ops, ops_rx) = mpsc::channel(SEND_QUEUE);
    let (done_tx, done) = mpsc::channel(SEND_QUEUE);
    let (dropped, dropped_rx) = oneshot::channel();
    let (reset, reset_rx) = oneshot::channel();
    let (reset_done, reset_done_rx) = oneshot::channel();
    (
        ProtocolSendStream {
            ops: Some(ops),
            done,
            unanswered: std::collections::VecDeque::with_capacity(SEND_QUEUE),
            ahead: 0,
            ahead_limit: send_ahead,
            end,
            reset: Some(reset),
            reset_done: Some(reset_done_rx),
            was_reset: false,
            _dropped: dropped,
        },
        SendPumpEnd {
            ops: ops_rx,
            done: done_tx,
            dropped: dropped_rx,
            reset: reset_rx,
            reset_done,
        },
    )
}

/// The send half of a protocol stream. Dropping it unfinished resets the
/// stream with [`RESET_CANCELLED`].
pub struct ProtocolSendStream {
    ops: Option<mpsc::Sender<SendOp>>,
    /// The pump's answer to each op, in the order they were sent.
    done: mpsc::Receiver<Result<()>>,
    /// The bytes of each op sent whose answer was not read yet, oldest
    /// first: writes handed on ahead of their answer, and the answer of a
    /// call that stopped waiting, left for the next op to read first.
    unanswered: std::collections::VecDeque<usize>,
    /// The sum of `unanswered`.
    ahead: usize,
    /// The most `ahead` may stay at once a write returns.
    ahead_limit: usize,
    /// How an opener's stream ended at its deadline; `None` on a handler's.
    end: Option<Arc<OpenerEnd>>,
    /// Sends an application reset code to the pump.
    reset: Option<oneshot::Sender<u64>>,
    /// Resolves once the pump has put the reset on the wire.
    reset_done: Option<oneshot::Receiver<()>>,
    /// Whether an application reset went out.
    was_reset: bool,
    /// Dropped with this half, which tells its pump to reset the stream
    /// even while it waits on the peer.
    _dropped: oneshot::Sender<()>,
}

impl ProtocolSendStream {
    /// Writes all of `bytes`, returning once the stream has taken them. A
    /// handler's half returns as soon as its pump has them queued, while at
    /// most 256 KiB of its writes are still to land; a queued write that
    /// fails is reported by the next write or by [`finish`](Self::finish).
    pub async fn write_all(&mut self, bytes: &[u8]) -> Result<()> {
        self.write_vec(bytes.to_vec()).await
    }

    /// [`write_all`](Self::write_all) of bytes the caller already owns,
    /// handed to the pump without a copy.
    pub async fn write_vec(&mut self, bytes: Vec<u8>) -> Result<()> {
        self.run(SendOp::Write(bytes)).await
    }

    /// Ends the stream after what was written, returning once every write
    /// and the finish landed. Nothing more can be written afterwards.
    pub async fn finish(&mut self) -> Result<()> {
        let finished = self.finish_ops().await;
        self.ops = None;
        finished
    }

    /// Resets the reply half with an application code, abandoning any write
    /// or finish still in flight, and returns once the connection has taken
    /// the reset; one closing at that moment may still lose it.
    /// Nothing more can be written afterwards. It ends only this half: the
    /// upload stays open until [`ProtocolRecvStream::stop`] or the handler
    /// returns, which stops it with [`STOP_HANDLED`].
    ///
    /// Codes below [`APP_CODE_MIN`] are reserved for the node and codes above
    /// [`APP_CODE_MAX`] cannot be encoded; both are refused with nothing sent,
    /// and the half stays usable. A valid call after one that succeeded does
    /// nothing and returns `Ok`. A call after the stream already ended
    /// reports the failure of a queued write, or
    /// [`Error::ConnectionClosed`].
    pub async fn reset(&mut self, code: u64) -> Result<()> {
        validate_app_code(code)?;
        if self.was_reset {
            return Ok(());
        }
        let (Some(reset), Some(done)) = (self.reset.take(), self.reset_done.take()) else {
            return Err(Error::ConnectionClosed { source: None });
        };
        // The pump may already have polled reset before it checks the queue.
        // Keep the queue open until it acknowledges the requested code.
        let sent = reset.send(code).is_ok() && done.await.is_ok();
        self.ops = None;
        if !sent {
            // The pump ended first: a write queued before says why.
            self.flush().await?;
            return Err(Error::ConnectionClosed { source: None });
        }
        self.was_reset = true;
        Ok(())
    }

    async fn finish_ops(&mut self) -> Result<()> {
        self.run(SendOp::Finish).await?;
        self.flush().await
    }

    async fn run(&mut self, op: SendOp) -> Result<()> {
        let bytes = match &op {
            SendOp::Write(bytes) => bytes.len(),
            SendOp::Finish => 0,
        };
        while self.unanswered.len() >= SEND_QUEUE {
            self.answer().await?;
        }
        let ops = self
            .ops
            .as_ref()
            .ok_or(Error::ConnectionClosed { source: None })?;
        if ops.send(op).await.is_err() {
            // The pump ended: a write queued before says why.
            self.flush().await?;
            return Err(self.pump_ended());
        }
        self.unanswered.push_back(bytes);
        self.ahead += bytes;
        while self.ahead > self.ahead_limit {
            self.answer().await?;
        }
        Ok(())
    }

    /// Reads every unread answer, failing on the first failure among them.
    async fn flush(&mut self) -> Result<()> {
        while !self.unanswered.is_empty() {
            self.answer().await?;
        }
        Ok(())
    }

    /// Reads the oldest unread answer.
    async fn answer(&mut self) -> Result<()> {
        let answer = self.done.recv().await.ok_or_else(|| self.pump_ended())?;
        if let Some(bytes) = self.unanswered.pop_front() {
            self.ahead -= bytes;
        }
        answer
    }

    fn pump_ended(&self) -> Error {
        match self.end.as_deref().and_then(OpenerEnd::error) {
            Some(error) => error,
            None => Error::ConnectionClosed { source: None },
        }
    }
}

/// The receive half of a protocol stream. Dropping it stops the stream with
/// [`RESET_CANCELLED`]. For a length-prefixed message, use
/// [`read_exact`](Self::read_exact) for the prefix and for the body.
pub struct ProtocolRecvStream {
    chunks: mpsc::Receiver<Result<Vec<u8>>>,
    pending: Vec<u8>,
    read: usize,
    /// The code its pump stops the stream with. Dropped unsent with this
    /// half, it tells the pump to stop with [`RESET_CANCELLED`] even while
    /// it waits on the peer.
    stop: Option<oneshot::Sender<u64>>,
    /// What an opener's pump still held when its deadline stopped it, to be
    /// read after the queue; `None` on a handler's, and once taken.
    tail: Option<oneshot::Receiver<Vec<u8>>>,
    /// How an opener's stream ended at its deadline; `None` on a handler's.
    end: Option<Arc<OpenerEnd>>,
    /// Resolves once the pump has put the stop on the wire.
    stop_done: Option<oneshot::Receiver<()>>,
    /// Whether an application stop went out.
    was_stopped: bool,
}

impl ProtocolRecvStream {
    /// Reads into `buf`: how many bytes, or `None` once the stream ended.
    pub async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        if self.read == self.pending.len() {
            let Some(chunk) = self.next_chunk().await? else {
                return Ok(None);
            };
            self.pending = chunk;
            self.read = 0;
        }
        let n = buf.len().min(self.pending.len() - self.read);
        buf[..n].copy_from_slice(&self.pending[self.read..self.read + n]);
        self.read += n;
        Ok(Some(n))
    }

    /// Fills `buf` exactly, reading across chunk boundaries.
    ///
    /// Returns [`Error::UnexpectedEof`] if the stream ends before `buf` is
    /// full, and [`Error::StreamReset`] if the peer reset or stopped it.
    pub async fn read_exact(&mut self, mut buf: &mut [u8]) -> Result<()> {
        let expected = buf.len();
        let mut received = 0;
        while !buf.is_empty() {
            match self.read(buf).await? {
                Some(0) => return Err(Error::UnexpectedEof { expected, received }),
                Some(n) => {
                    received += n;
                    buf = &mut buf[n..];
                }
                None => return Err(Error::UnexpectedEof { expected, received }),
            }
        }
        Ok(())
    }

    /// The next bytes as they arrived, without a copy: what
    /// [`read`](Self::read) would hand out next, or `None` once the stream
    /// ended.
    pub async fn read_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        if self.read < self.pending.len() {
            let rest = self.pending.split_off(self.read);
            self.pending.clear();
            self.read = 0;
            return Ok(Some(rest));
        }
        self.next_chunk().await
    }

    /// The next chunk from the pump: the queue first, then what the pump
    /// still held at an opener's deadline, then how the stream ended.
    async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        if let Some(chunk) = self.chunks.recv().await {
            return chunk.map(Some);
        }
        if let Some(tail) = &mut self.tail {
            let held = tail.await;
            self.tail = None;
            if let Ok(held) = held {
                if !held.is_empty() {
                    return Ok(Some(held));
                }
            }
        }
        self.ended().map(|()| None)
    }

    /// Reads to the end of the stream, refusing more than `limit` bytes.
    pub async fn read_to_end(&mut self, limit: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = self.read_chunk().await? {
            if out.is_empty() {
                out = chunk;
            } else {
                out.extend_from_slice(&chunk);
            }
            if out.len() > limit {
                return Err(
                    p2p::Error::Codec(format!("stream is longer than {limit} bytes")).into(),
                );
            }
        }
        Ok(out)
    }

    /// What a closed chunk queue means once everything queued was read: a
    /// clean end, or how an opener's deadline ended the stream.
    fn ended(&self) -> Result<()> {
        match self.end.as_deref().and_then(OpenerEnd::read_error) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Stops this half with [`RESET_CANCELLED`], for a handler that takes
    /// nothing from the stream: the opener's finish fails, where a handler
    /// that merely returns lets it hold. Unread bytes are thrown away.
    /// Returns once the stop has gone out, so a reply half dropped after it
    /// resets second and an opener that saw the reset has the stop too.
    pub async fn refuse(&mut self) {
        self.stop = None;
        self.pending.clear();
        self.read = 0;
        // The receive pump lets go of its end once it has stopped the half.
        while self.chunks.recv().await.is_some() {}
    }

    /// Stops the upload half with an application code and returns once the
    /// connection has taken the stop; one closing at that moment may still
    /// lose it. It ends only this half: the reply stays open.
    ///
    /// Bytes already queued for this half stay readable; any other bytes that
    /// arrived before the stop may be discarded. After them a read returns
    /// `None`, as at the end of an upload the opener finished: a handler that
    /// stopped must not read what it got as the whole upload.
    ///
    /// Codes below [`APP_CODE_MIN`] are reserved for the node and codes above
    /// [`APP_CODE_MAX`] cannot be encoded; both are refused with nothing sent,
    /// and the half stays usable. A valid call after one that succeeded does
    /// nothing and returns `Ok`. A call after this half received the upload's
    /// end returns [`Error::ConnectionClosed`]. A stop that overtakes an end
    /// still on its way to this half returns `Ok`, though an opener that
    /// already finished may not see the code.
    pub async fn stop(&mut self, code: u64) -> Result<()> {
        validate_app_code(code)?;
        if self.was_stopped {
            return Ok(());
        }
        let (Some(stop), Some(done)) = (self.stop.take(), self.stop_done.take()) else {
            return Err(Error::ConnectionClosed { source: None });
        };
        if stop.send(code).is_err() || done.await.is_err() {
            return Err(Error::ConnectionClosed { source: None });
        }
        self.was_stopped = true;
        Ok(())
    }

    /// Drops this half as a handler that returned: the stream stops with
    /// [`STOP_HANDLED`] rather than [`RESET_CANCELLED`].
    pub(super) fn handled(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(STOP_HANDLED);
        }
    }
}

/// Resets a bridged stream from the node's side: the receive pump stops its
/// half with [`RESET_CANCELLED`] first, then the send pump resets its half,
/// whatever its handler is doing. Dropped unfired, it does nothing.
pub(super) struct StreamCancel {
    send: oneshot::Sender<()>,
    recv: oneshot::Sender<()>,
}

impl StreamCancel {
    /// Resets the stream: its send half with, and its receive half stopped
    /// with, [`RESET_CANCELLED`].
    pub(super) fn fire(self) {
        let _ = self.send.send(());
        let _ = self.recv.send(());
    }
}

/// Resolves once the [`StreamCancel`] fired; never, when it was dropped
/// unfired.
async fn fired(cancel: oneshot::Receiver<()>) {
    if cancel.await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Bridges the pinc halves of a stream to `Send` handles: the returned pumps
/// run on the endpoint's thread until their half is done or the returned
/// [`StreamCancel`] fires. The send half may leave up to `send_ahead` bytes
/// of writes unanswered.
pub(super) fn bridge<H>(
    send: SendStream<H>,
    recv: RecvStream<H>,
    send_ahead: usize,
) -> (
    ProtocolSendStream,
    ProtocolRecvStream,
    impl std::future::Future<Output = ()>,
    impl std::future::Future<Output = ()>,
    StreamCancel,
)
where
    H: Hosted,
{
    bridge_with_end(send, recv, send_ahead, None)
}

/// How an opener's stream ended at its protocol deadline. The halves report
/// it only after everything already queued was read, so a reader sees what
/// was in flight first. A peer reset that had already arrived when the
/// deadline fired wins over the deadline: the peer ended the stream first. So
/// does its clean end, for reads alone: the reply arrived whole, but the
/// deadline still cut whatever the opener had left to write.
#[derive(Default)]
pub(super) struct OpenerEnd {
    timed_out: AtomicBool,
    /// The peer's reset code plus one; zero while none was seen.
    peer_reset: AtomicU64,
    /// Whether the peer's half ended cleanly with all of it handed on.
    reply_ended: AtomicBool,
}

impl OpenerEnd {
    /// Marks the stream as cancelled at its deadline.
    pub(super) fn time_out(&self) {
        self.timed_out.store(true, Ordering::Release);
    }

    fn peer_reset(&self, code: u64) {
        self.peer_reset
            .store(code.saturating_add(1), Ordering::Release);
    }

    fn reply_ended(&self) {
        self.reply_ended.store(true, Ordering::Release);
    }

    /// What a read past everything queued fails with.
    fn read_error(&self) -> Option<Error> {
        if self.reply_ended.load(Ordering::Acquire) {
            return None;
        }
        self.error()
    }

    fn error(&self) -> Option<Error> {
        match self.peer_reset.load(Ordering::Acquire) {
            0 if self.timed_out.load(Ordering::Acquire) => Some(Error::StreamDeadline),
            0 => None,
            code => {
                let code = code - 1;
                Some(Error::StreamReset {
                    code,
                    source: pinc::Error::new(
                        pinc::ErrorKind::Reset(code),
                        "stream reset by the peer",
                    ),
                })
            }
        }
    }
}

/// [`bridge`] for an opener: also returns the [`OpenerEnd`] its deadline
/// marks before firing the [`StreamCancel`].
pub(super) fn bridge_opener<H>(
    send: SendStream<H>,
    recv: RecvStream<H>,
) -> (
    ProtocolSendStream,
    ProtocolRecvStream,
    impl std::future::Future<Output = ()>,
    impl std::future::Future<Output = ()>,
    StreamCancel,
    Arc<OpenerEnd>,
)
where
    H: Hosted,
{
    let end = Arc::new(OpenerEnd::default());
    let (send, recv, pump_send, pump_recv, cancel) =
        bridge_with_end(send, recv, 0, Some(Arc::clone(&end)));
    (send, recv, pump_send, pump_recv, cancel, end)
}

fn bridge_with_end<H>(
    send: SendStream<H>,
    recv: RecvStream<H>,
    send_ahead: usize,
    end: Option<Arc<OpenerEnd>>,
) -> (
    ProtocolSendStream,
    ProtocolRecvStream,
    impl std::future::Future<Output = ()>,
    impl std::future::Future<Output = ()>,
    StreamCancel,
)
where
    H: Hosted,
{
    let (send_half, pump_end) = send_half_with_end(send_ahead, end.clone());
    let (chunks_tx, chunks) = mpsc::channel(RECV_QUEUE);
    let (stop, stop_rx) = oneshot::channel();
    let (tail_tx, tail) = end.is_some().then(oneshot::channel).unzip();
    let (stop_done, stop_done_rx) = oneshot::channel();
    let (cancel_send, cancel_send_rx) = oneshot::channel();
    let (cancel_recv, cancel_recv_rx) = oneshot::channel();
    // The send pump resets only once the receive pump has stopped its half
    // (or is gone): the opener hears the stop before the reset.
    let (stopped, stopped_rx) = oneshot::channel();
    (
        send_half,
        ProtocolRecvStream {
            chunks,
            pending: Vec::new(),
            read: 0,
            stop: Some(stop),
            stop_done: Some(stop_done_rx),
            was_stopped: false,
            tail,
            end: end.clone(),
        },
        pump_send(send, pump_end, cancel_send_rx, stopped_rx),
        pump_recv(
            recv,
            chunks_tx,
            stop_rx,
            stop_done,
            cancel_recv_rx,
            stopped,
            end.zip(tail_tx),
        ),
        StreamCancel {
            send: cancel_send,
            recv: cancel_recv,
        },
    )
}

/// Run the send half's writes and its finish until it is done. A half
/// dropped unfinished, between two writes or in the middle of one, or a
/// cancel, resets the stream: the write in flight is abandoned with it. An
/// application reset abandons a write or finish in flight the same way. On a
/// cancel it waits for the receive pump's stop to go out before resetting.
async fn pump_send<H>(
    mut send: SendStream<H>,
    end: SendPumpEnd,
    cancel: oneshot::Receiver<()>,
    stopped: oneshot::Receiver<()>,
) where
    H: Hosted,
{
    let SendPumpEnd {
        mut ops,
        done,
        dropped,
        reset,
        reset_done,
    } = end;
    let cancelled = fired(cancel);
    futures::pin_mut!(cancelled);
    let mut ended = futures::future::select(cancelled, dropped)
        .map(|either| match either {
            futures::future::Either::Left(((), _)) => true,
            futures::future::Either::Right(_) => false,
        })
        .fuse();
    let reset = async move {
        match reset.await {
            Ok(code) => code,
            Err(_) => std::future::pending::<u64>().await,
        }
    };
    futures::pin_mut!(reset);
    let mut was_cancelled = false;
    loop {
        let action = futures::select_biased! {
            code = reset.as_mut().fuse() => PumpAction::Reset(code),
            cancelled = ended => PumpAction::End(cancelled),
            op = ops.recv().fuse() => PumpAction::Op(op),
        };
        match action {
            PumpAction::Reset(code) => {
                send.reset(code).await;
                let _ = reset_done.send(());
                return;
            }
            PumpAction::End(cancelled) => {
                was_cancelled = cancelled;
                break;
            }
            PumpAction::Op(op) => match op {
                Some(SendOp::Write(bytes)) => {
                    let written = futures::select_biased! {
                        code = reset.as_mut().fuse() => InFlight::Reset(code),
                        cancelled = ended => InFlight::Ended(cancelled),
                        written = send.write_all(&bytes).fuse() => InFlight::Done(written.map_err(stream_error)),
                    };
                    let written = match written {
                        InFlight::Done(written) => written,
                        InFlight::Reset(code) => {
                            send.reset(code).await;
                            let _ = reset_done.send(());
                            return;
                        }
                        InFlight::Ended(cancelled) => {
                            was_cancelled = cancelled;
                            break;
                        }
                    };
                    let failed = written.is_err();
                    let _ = done.send(written).await;
                    if failed {
                        return;
                    }
                }
                Some(SendOp::Finish) => {
                    let finished = futures::select_biased! {
                        code = reset.as_mut().fuse() => InFlight::Reset(code),
                        cancelled = ended => InFlight::Ended(cancelled),
                        finished = send.finish().fuse() => InFlight::Done(finished),
                    };
                    let finished = match finished {
                        InFlight::Done(finished) => finished,
                        InFlight::Reset(code) => {
                            send.reset(code).await;
                            let _ = reset_done.send(());
                            return;
                        }
                        InFlight::Ended(cancelled) => {
                            was_cancelled = cancelled;
                            break;
                        }
                    };
                    let _ = done.send(finish_outcome(finished)).await;
                    return;
                }
                None => break,
            },
        }
    }
    if was_cancelled {
        // The receive pump stops the upload half first, so the peer sees its
        // upload stopped before the reply half resets.
        let _ = stopped.await;
    }
    send.reset(RESET_CANCELLED).await;
}

/// How a write or finish in flight ended: an application reset abandons it,
/// as a dropped half or a cancel does.
enum InFlight<T> {
    Reset(u64),
    Ended(bool),
    Done(T),
}

enum PumpAction {
    Reset(u64),
    End(bool),
    Op(Option<SendOp>),
}

/// What a finish that ended with `finished` tells the caller. A peer whose
/// handler returned before reading to the end stops the stream with
/// [`STOP_HANDLED`]: our side still ended where it meant to, so the finish
/// holds. Any other stop fails it: [`RESET_CANCELLED`] is the peer
/// cancelling the stream at its deadline, with what was written untaken,
/// and the rest (busy, too large) are the peer refusing.
fn finish_outcome(finished: pinc::Result<()>) -> Result<()> {
    match finished {
        Err(error) if matches!(error.kind(), pinc::ErrorKind::Stopped(STOP_HANDLED)) => Ok(()),
        other => other.map_err(stream_error),
    }
}

async fn requested_stop(
    stop: oneshot::Receiver<u64>,
    cancel: oneshot::Receiver<()>,
    done: oneshot::Sender<()>,
) -> Option<(u64, oneshot::Sender<()>)> {
    let cancelled = fired(cancel);
    futures::pin_mut!(cancelled);
    match futures::future::select(stop, cancelled).await {
        futures::future::Either::Left((Ok(code), _)) => Some((code, done)),
        _ => None,
    }
}

/// Hand on what the stream receives until it ends, its half is dropped or
/// the stream is cancelled. An opener's reader still gets what had arrived by
/// then through its `opener` tail, without the pump waiting for it to read.
async fn pump_recv<H>(
    mut recv: RecvStream<H>,
    chunks: mpsc::Sender<Result<Vec<u8>>>,
    stop: oneshot::Receiver<u64>,
    stop_done: oneshot::Sender<()>,
    cancel: oneshot::Receiver<()>,
    stopped: oneshot::Sender<()>,
    opener: Option<(Arc<OpenerEnd>, oneshot::Sender<Vec<u8>>)>,
) where
    H: Hosted,
{
    let mut unsent = Vec::new();
    let stop = requested_stop(stop, cancel, stop_done).fuse();
    futures::pin_mut!(stop);
    let request = loop {
        let mut chunk = Vec::new();
        let read = futures::select_biased! {
            code = stop => Err(code),
            read = recv.read_with(|bytes| append_gathered(&mut chunk, bytes)).fuse() => Ok(read),
        };
        match read {
            Err(code) => break code,
            Ok(Ok(Some(_))) => {
                gather(&mut recv, &mut chunk);
                // A full queue under a handler stuck in synchronous code must
                // not hold off a cancel.
                let room = futures::select_biased! {
                    code = stop => Err(code),
                    room = chunks.reserve().fuse() => Ok(room),
                };
                match room {
                    Ok(Ok(slot)) => slot.send(Ok(chunk)),
                    // The half went, its stop code sent or dropped with it.
                    Ok(Err(_)) => break (&mut stop).await,
                    Err(code) => {
                        unsent = chunk;
                        break code;
                    }
                }
            }
            Ok(Ok(None)) => {
                if let Some((end, _)) = &opener {
                    end.reply_ended();
                }
                return;
            }
            Ok(Err(error)) => {
                // Recorded before the reader has it, so a deadline that fires
                // later cannot claim the stream for the writes.
                if let (Some((end, _)), Some(code)) = (&opener, reset_code(&error)) {
                    end.peer_reset(code);
                }
                futures::select_biased! {
                    _ = stop => {}
                    _ = chunks.send(Err(stream_error(error))).fuse() => {}
                }
                return;
            }
        }
    };
    if let Some((end, tail)) = opener {
        let ended = take_held(&mut recv, &mut unsent, &end, !tail.is_closed());
        let _ = tail.send(unsent);
        if ended {
            let _ = stopped.send(());
            return;
        }
    }
    recv.stop(request.as_ref().map_or(RESET_CANCELLED, |(code, _)| *code))
        .await;
    let _ = stopped.send(());
    if let Some((_, done)) = request {
        let _ = done.send(());
    }
}

fn validate_app_code(code: u64) -> Result<()> {
    if code < APP_CODE_MIN {
        return Err(Error::ReservedStreamCode {
            code,
            min: APP_CODE_MIN,
        });
    }
    if code > APP_CODE_MAX {
        return Err(Error::StreamCodeTooLarge {
            code,
            max: APP_CODE_MAX,
        });
    }
    Ok(())
}

/// Adds to `held` what the stream already holds, without waiting, and marks
/// `end` with the peer's end met behind it: whether there was one. At most the
/// stream's receive window is held; with `keep` false it is dropped unread.
fn take_held<H>(recv: &mut RecvStream<H>, held: &mut Vec<u8>, end: &OpenerEnd, keep: bool) -> bool
where
    H: Hosted,
{
    loop {
        let read = recv
            .read_with(|bytes| {
                if keep {
                    held.extend_from_slice(bytes);
                }
                bytes.len()
            })
            .now_or_never();
        match read {
            Some(Ok(Some(n))) if n > 0 => {}
            Some(Ok(None)) => {
                end.reply_ended();
                return true;
            }
            Some(Err(error)) => {
                let reset = reset_code(&error);
                if let Some(code) = reset {
                    end.peer_reset(code);
                }
                return reset.is_some();
            }
            _ => return false,
        }
    }
}

fn reset_code(error: &pinc::Error) -> Option<u64> {
    match error.kind() {
        pinc::ErrorKind::Reset(code) => Some(code),
        _ => None,
    }
}

/// Adds to `chunk` what `recv` already holds, up to [`RECV_GATHER`] bytes,
/// without waiting: a fast upload crosses to its reader once per batch, not
/// once per packet. An end or a failure met here stays with the stream for
/// the next read to report.
fn gather<H>(recv: &mut RecvStream<H>, chunk: &mut Vec<u8>)
where
    H: Hosted,
{
    while chunk.len() < RECV_GATHER {
        let read = recv
            .read_with(|bytes| append_gathered(chunk, bytes))
            .now_or_never();
        if !matches!(read, Some(Ok(Some(n))) if n > 0) {
            break;
        }
    }
}

fn append_gathered(chunk: &mut Vec<u8>, bytes: &[u8]) -> usize {
    let take = bytes.len().min(RECV_GATHER.saturating_sub(chunk.len()));
    chunk.extend_from_slice(&bytes[..take]);
    take
}

fn stream_error(source: pinc::Error) -> Error {
    match source.kind() {
        pinc::ErrorKind::Stopped(code) | pinc::ErrorKind::Reset(code) => {
            Error::StreamReset { code, source }
        }
        pinc::ErrorKind::Closed { .. } | pinc::ErrorKind::Shutdown => Error::ConnectionClosed {
            source: Some(source),
        },
        _ => Error::Stream(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn stopped(code: u64) -> pinc::Result<()> {
        Err(pinc::Error::new(pinc::ErrorKind::Stopped(code), "stopped"))
    }

    #[test]
    fn reset_keeps_the_queue_open_until_confirmed() {
        futures::executor::block_on(async {
            let (mut send, mut pump) = send_half(1024);
            assert!(futures::poll!(&mut pump.reset).is_pending());
            let reset = send.reset(APP_CODE_MIN);
            futures::pin_mut!(reset);
            assert!(futures::poll!(&mut reset).is_pending());
            assert!(pump.ops.recv().now_or_never().is_none());
            assert_eq!(pump.reset.await.unwrap(), APP_CODE_MIN);
            pump.reset_done.send(()).unwrap();
            reset.await.unwrap();
            assert!(pump.ops.recv().await.is_none());
        });
    }

    #[test]
    fn cancellation_does_not_confirm_a_stop() {
        futures::executor::block_on(async {
            let (_sender, stop) = oneshot::channel();
            let (cancel, cancelled) = oneshot::channel();
            let (done, ack) = oneshot::channel();
            let request = requested_stop(stop, cancelled, done);
            futures::pin_mut!(request);
            assert!(futures::poll!(&mut request).is_pending());
            cancel.send(()).unwrap();
            assert!(request.await.is_none());
            assert!(ack.await.is_err());
        });
    }

    #[test]
    fn a_gather_never_exceeds_its_cap_and_keeps_the_bytes_in_order() {
        let bytes: Vec<u8> = (0..RECV_GATHER + 16 * 1024)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut offset = 0;
        let feeds = [16_359, 16_384];
        let mut next_feed = 0;
        let mut gathered = Vec::new();
        while offset < bytes.len() {
            let mut chunk = Vec::new();
            while chunk.len() < RECV_GATHER && offset < bytes.len() {
                let end = (offset + feeds[next_feed]).min(bytes.len());
                offset += append_gathered(&mut chunk, &bytes[offset..end]);
                next_feed = (next_feed + 1) % feeds.len();
            }
            assert!(chunk.len() <= RECV_GATHER);
            gathered.extend_from_slice(&chunk);
        }
        assert_eq!(gathered, bytes);

        let mut full = vec![1; RECV_GATHER];
        assert_eq!(append_gathered(&mut full, &[2]), 0);
        assert_eq!(full.len(), RECV_GATHER);
        assert!(full.iter().all(|byte| *byte == 1));

        let mut empty = Vec::new();
        assert_eq!(append_gathered(&mut empty, &bytes), RECV_GATHER);
        assert_eq!(empty, bytes[..RECV_GATHER]);
    }

    #[test]
    fn only_a_handled_stop_lets_a_finish_hold() {
        assert!(finish_outcome(Ok(())).is_ok());
        assert!(finish_outcome(stopped(STOP_HANDLED)).is_ok());
        assert!(matches!(
            finish_outcome(stopped(RESET_CANCELLED)),
            Err(Error::StreamReset {
                code: RESET_CANCELLED,
                ..
            })
        ));
    }

    #[test]
    fn application_codes_cannot_use_the_nodes_range() {
        assert!(matches!(
            validate_app_code(APP_CODE_MIN - 1),
            Err(Error::ReservedStreamCode { .. })
        ));
        assert!(validate_app_code(APP_CODE_MIN).is_ok());
        assert!(validate_app_code(APP_CODE_MAX).is_ok());
        assert!(matches!(
            validate_app_code(APP_CODE_MAX + 1),
            Err(Error::StreamCodeTooLarge { .. })
        ));
    }

    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.read_exact")]
    fn read_exact_fills_across_chunks_and_reports_a_short_stream() {
        futures::executor::block_on(async {
            let (chunks_tx, chunks) = mpsc::channel(4);
            chunks_tx.send(Ok(vec![1, 2, 3])).await.unwrap();
            chunks_tx.send(Ok(vec![4, 5, 6, 7])).await.unwrap();
            let mut recv = ProtocolRecvStream {
                chunks,
                pending: Vec::new(),
                read: 0,
                stop: None,
                tail: None,
                end: None,
                stop_done: None,
                was_stopped: false,
            };
            let mut exact = [0; 7];
            recv.read_exact(&mut exact).await.unwrap();
            assert_eq!(exact, [1, 2, 3, 4, 5, 6, 7]);

            let (chunks_tx, chunks) = mpsc::channel(4);
            chunks_tx.send(Ok(vec![1, 2, 3])).await.unwrap();
            drop(chunks_tx);
            let mut recv = ProtocolRecvStream {
                chunks,
                pending: Vec::new(),
                read: 0,
                stop: None,
                tail: None,
                end: None,
                stop_done: None,
                was_stopped: false,
            };
            let error = recv.read_exact(&mut [0; 5]).await.unwrap_err();
            assert!(matches!(
                error,
                Error::UnexpectedEof {
                    expected: 5,
                    received: 3
                }
            ));

            let (chunks_tx, chunks) = mpsc::channel(1);
            chunks_tx
                .send(Err(Error::StreamReset {
                    code: RESET_CANCELLED,
                    source: pinc::Error::new(pinc::ErrorKind::Reset(RESET_CANCELLED), "reset"),
                }))
                .await
                .unwrap();
            let mut recv = ProtocolRecvStream {
                chunks,
                pending: Vec::new(),
                read: 0,
                stop: None,
                tail: None,
                end: None,
                stop_done: None,
                was_stopped: false,
            };
            let error = recv.read_exact(&mut [0; 5]).await.unwrap_err();
            assert!(matches!(
                error,
                Error::StreamReset {
                    code: RESET_CANCELLED,
                    ..
                }
            ));
        });
    }

    /// An opener cut at its deadline reads what had already arrived first,
    /// then the peer's reset when one had reached it, else the deadline.
    #[test]
    #[mantra_macros::req_test("defra.stream_protocols.deadline.opener")]
    fn an_opener_reads_what_arrived_before_how_its_deadline_ended_it() {
        futures::executor::block_on(async {
            for peer_reset in [false, true] {
                let end = Arc::new(OpenerEnd::default());
                let (chunks_tx, chunks) = mpsc::channel(4);
                chunks_tx.send(Ok(vec![1, 2])).await.unwrap();
                drop(chunks_tx);
                if peer_reset {
                    end.peer_reset(RESET_CANCELLED);
                }
                end.time_out();
                let mut recv = ProtocolRecvStream {
                    chunks,
                    pending: Vec::new(),
                    read: 0,
                    stop: None,
                    tail: None,
                    end: Some(Arc::clone(&end)),
                    stop_done: None,
                    was_stopped: false,
                };
                assert_eq!(recv.read_chunk().await.unwrap(), Some(vec![1, 2]));
                let error = recv.read_chunk().await.unwrap_err();
                if peer_reset {
                    assert!(
                        matches!(
                            error,
                            Error::StreamReset {
                                code: RESET_CANCELLED,
                                ..
                            }
                        ),
                        "{error:?}"
                    );
                } else {
                    assert!(matches!(error, Error::StreamDeadline), "{error:?}");
                }
            }
        });
    }
}
