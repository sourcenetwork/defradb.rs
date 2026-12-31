//! Exports a block backup from a peer and imports one into it. Neither is
//! ever sent again: a stream that ends without its answer says what is known
//! of it, and the caller decides. `proofs/tla/P2pRpcBackup.tla` specifies the
//! peer's side.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use std::fmt::Display;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};

use defra_pinc::{DefraProtocol, ProtocolSendStream};
use futures::future::{select, Either};
use futures::{Stream, StreamExt};
use query::txn::WriteOutcome;

use super::backup_wire::Upload;
use super::{BackupExportRequest, StreamOperation, WRITE_LIMIT};
use crate::rpc::client::{CallError, RpcClient, LAST_READ};
use crate::rpc::frame::{self, Call, Failure, FrameError, Reader, Reply, CHUNK, VERSION};

/// A block backup being exported from a peer. It holds both halves of its
/// stream for as long as it lives, and sends nothing once any parent chain is
/// sent: dropping it tells the peer the caller left, and the peer drops the
/// core's export, and its worker then lets go of the snapshot.
pub struct RpcExport {
    client: RpcClient,
    // Open, never written again: the peer ends the export when this half closes.
    _send: ProtocolSendStream,
    replies: Reader,
    /// The peer's first reply, when the stop of the upload found it.
    first: Option<Reply>,
    /// Whether a frame of the peer has arrived.
    started: bool,
    over: bool,
}

impl RpcClient {
    /// Opens a block backup of the peer's collections `request` names, every
    /// one when it names none. A refusal is [`CallError::Refused`], and comes
    /// from [`RpcExport::next`]: the peer answers after the call is handed
    /// over. A peer with no place for another stream gives [`CallError::Busy`].
    pub async fn export_backup(
        &self,
        request: BackupExportRequest,
    ) -> Result<RpcExport, CallError> {
        let (send, replies) = self
            .open_backup(StreamOperation::BackupExport(request))
            .await?;
        Ok(RpcExport {
            client: self.clone(),
            _send: send,
            replies,
            first: None,
            started: false,
            over: false,
        })
    }

    /// Opens an incremental block backup, whose request and parent chain are
    /// `body`, as the HTTP export takes them (`defra.backup.car.incremental`).
    /// A peer that refuses while the chain is still being sent stops it: the
    /// refusal is [`CallError::Refused`], and no more of `body` is read.
    pub async fn export_backup_chain<S, E>(&self, body: S) -> Result<RpcExport, CallError>
    where
        S: Stream<Item = Result<Vec<u8>, E>>,
        E: Display,
    {
        let (mut send, mut replies) = self.open_backup(StreamOperation::BackupExportChain).await?;
        let sent = AtomicBool::new(false);
        let first = match upload(&mut send, &mut replies, body, &sent).await {
            Ok(()) => None,
            Err(stopped) => match self.settle(stopped, &mut replies, false).await {
                Settled::Answered(reply) => Some(reply),
                Settled::Failed(error) => return Err(error),
            },
        };
        Ok(RpcExport {
            client: self.clone(),
            _send: send,
            replies,
            started: first.is_some(),
            first,
            over: false,
        })
    }

    /// Sends `pieces` as a block backup for the peer to import, and waits
    /// until the peer has recorded it. `length` is its size, which a peer that
    /// bounds uploads requires. A peer that refuses while the pieces are still
    /// going stops them: the refusal is [`CallError::Refused`], and no more of
    /// `pieces` is read. A backup that was cut is no whole one: the peer
    /// records nothing of it, and importing it again finishes what it merged.
    ///
    /// The outcome of a failure is `aborted` when no piece was sent, and
    /// `indeterminate` once one was, unless the peer says.
    pub async fn import_backup<S, E>(&self, length: Option<u64>, pieces: S) -> Result<(), CallError>
    where
        S: Stream<Item = Result<Vec<u8>, E>>,
        E: Display,
    {
        let (mut send, mut replies) = self
            .open_backup(StreamOperation::BackupImport { length })
            .await?;
        let sent = AtomicBool::new(false);
        let uploaded = upload(&mut send, &mut replies, pieces, &sent).await;
        let sent = sent.load(Ordering::Relaxed);
        let uploaded = match uploaded {
            Ok(()) => match p2p::rt::time::timeout(WRITE_LIMIT, send.finish()).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(Stopped::Write {
                    error: Some(FrameError::Stream(error)),
                    sent,
                    ended: true,
                }),
                Err(_) => Err(Stopped::Write {
                    error: None,
                    sent,
                    ended: true,
                }),
            },
            stopped => stopped,
        };
        let answer = match uploaded {
            Ok(()) => {
                let read = replies.read::<Reply>().await;
                self.answer(read, &replies, sent)
            }
            Err(stopped) => match self.settle(stopped, &mut replies, true).await {
                Settled::Answered(reply) => self.answer(Ok(reply), &replies, sent),
                Settled::Failed(error) => Err(error),
            },
        };
        // Leaving before the end would tell the peer its answer was not taken.
        // Only an answer that was read has an end to wait for: any other stop
        // already knows how the stream ended.
        if matches!(answer, Ok(()) | Err(CallError::Refused(_))) {
            let _ = p2p::rt::time::timeout(LAST_READ, replies.end()).await;
        }
        answer
    }

    /// What the peer's reply to a whole upload comes to.
    fn answer(
        &self,
        read: Result<Reply, FrameError>,
        replies: &Reader,
        sent: bool,
    ) -> Result<(), CallError> {
        let outcome = import_outcome(sent);
        match read {
            Ok(Reply::Ok(_)) => Ok(()),
            Ok(Reply::Error(failure)) => Err(CallError::Refused(decided(failure, outcome))),
            Ok(_) => Err(self.no_answer("a malformed result", Some(outcome))),
            Err(error) => Err(self.cut(error, replies, true, sent)),
        }
    }

    /// A backup call that did not open. Only the call was handed over, at
    /// most, so a lost connection ran nothing: an import it opens restores
    /// nothing without bytes.
    pub(in crate::rpc) fn backup_not_opened(
        &self,
        error: defra_pinc::Error,
        may_write: bool,
    ) -> CallError {
        self.open_failed(error, may_write, may_write.then_some(WriteOutcome::Aborted))
    }

    async fn open_backup(
        &self,
        operation: StreamOperation,
    ) -> Result<(ProtocolSendStream, Reader), CallError> {
        let may_write = operation.may_write();
        let call = Call {
            version: VERSION,
            token: self.token.clone(),
            txn: None,
            operation,
        };
        let body = call.encode().map_err(CallError::NotSent)?;
        let (send, recv) = self
            .transport
            .open_defra_stream(
                &self.peer,
                self.addrs.clone(),
                DefraProtocol::RpcStream,
                body,
            )
            .await
            .map_err(|error| self.backup_not_opened(error, may_write))?;
        Ok((send, Reader::new(recv)))
    }

    /// What an upload that stopped came to, decided here for every way it
    /// stops. A write that failed is not the end of it: the peer's last word,
    /// a reply or a reset, is read for as long as [`LAST_READ`], and what it
    /// says decides, in this order: a refusal, a place the peer had none for
    /// (before any frame of it), a protocol it does not serve (`aborted`), and
    /// otherwise a stream lost with its outcome. A peer that says nothing
    /// leaves the failure of the write to say it. A reply to an upload whose
    /// end was handed over is its answer, however the write of the end came
    /// out.
    async fn settle(&self, stopped: Stopped, replies: &mut Reader, import: bool) -> Settled {
        let outcome = |sent: bool| import.then(|| import_outcome(sent));
        let refused = |failure: Failure, sent: bool| match import {
            true => decided(failure, import_outcome(sent)),
            false => failure,
        };
        let failed = match stopped {
            Stopped::Replied(Reply::Error(failure), sent) => {
                CallError::Refused(refused(failure, sent))
            }
            Stopped::Replied(_, sent) => self.no_answer("a malformed message", outcome(sent)),
            Stopped::Read(error, sent) => self.cut(error, replies, import, sent),
            Stopped::Source(reason, sent) => CallError::Source {
                reason,
                outcome: outcome(sent),
            },
            Stopped::Write { error, sent, ended } => {
                let told = p2p::rt::time::timeout(LAST_READ, replies.read::<Reply>()).await;
                match (told, error) {
                    (Ok(Ok(Reply::Error(failure))), _) => {
                        CallError::Refused(refused(failure, sent))
                    }
                    (Ok(Ok(reply)), _) if ended => return Settled::Answered(reply),
                    (Ok(Ok(_)), _) => self.no_answer("a malformed message", outcome(sent)),
                    (Ok(Err(read)), write) => self.after_write(read, replies, write, import, sent),
                    (Err(_), Some(write)) => self.cut(write, replies, import, sent),
                    (Err(_), None) => {
                        let reason = format!("the peer took nothing for {WRITE_LIMIT:?}");
                        self.no_answer(reason, outcome(sent))
                    }
                }
            }
        };
        Settled::Failed(failed)
    }

    /// A write that failed, and then a read of `replies` that failed. What the
    /// peer's own last word says stands, a reset or bytes that are no whole
    /// message; a read that says nothing leaves the failure of the write to say
    /// it. Both are told through [`Self::cut`], which asks `replies` whether the
    /// peer has said anything.
    fn after_write(
        &self,
        read: FrameError,
        replies: &Reader,
        write: Option<FrameError>,
        import: bool,
        sent: bool,
    ) -> CallError {
        match write {
            Some(write) if read.says_nothing() && !replies.holds_bytes() => {
                self.cut(write, replies, import, sent)
            }
            _ => self.cut(read, replies, import, sent),
        }
    }

    /// A stream that ended without its answer, read through `replies`. For an import, `aborted` while
    /// no piece was sent, and `indeterminate` once one was, whatever the
    /// reset says, since the peer may have taken the pieces: only a peer that
    /// does not serve the protocol is known to have run nothing, and
    /// [`Self::lost_reading`] says that as `NotServed`.
    fn cut(&self, error: FrameError, replies: &Reader, import: bool, sent: bool) -> CallError {
        match self.lost_reading(error, import, false, replies) {
            CallError::NoAnswer {
                peer,
                reason,
                outcome: Some(_),
            } if import => CallError::NoAnswer {
                peer,
                reason,
                outcome: Some(match sent {
                    true => WriteOutcome::Indeterminate,
                    false => WriteOutcome::Aborted,
                }),
            },
            other => other,
        }
    }
}

/// Why an upload stopped before its end was sent, and whether a piece was
/// sent by then.
enum Stopped {
    /// The peer replied: its refusal, or what no upload gets.
    Replied(Reply, bool),
    Read(FrameError, bool),
    /// The pieces' source failed.
    Source(String, bool),
    /// A write failed, or the peer took nothing for the write limit (`error`
    /// is `None`). `ended` once the end message was being written.
    Write {
        error: Option<FrameError>,
        sent: bool,
        ended: bool,
    },
}

/// What [`RpcClient::settle`] made of a stopped upload.
enum Settled {
    /// The peer's reply to an upload whose end was handed over.
    Answered(Reply),
    Failed(CallError),
}

/// What is known of an import that failed before the peer answered.
fn import_outcome(sent: bool) -> WriteOutcome {
    match sent {
        true => WriteOutcome::Indeterminate,
        false => WriteOutcome::Aborted,
    }
}

/// `failure` with `outcome`, unless the peer decided.
fn decided(failure: Failure, outcome: WriteOutcome) -> Failure {
    Failure {
        outcome: failure.outcome.or(Some(outcome)),
        ..failure
    }
}

/// Sends `pieces` and the end, unless the peer replies first: a reply while
/// the pieces are going is a refusal, and stops them. `sent` is set before a
/// piece is written, so a piece the peer may have is never counted unsent.
///
/// Once the end is handed over the peer's reply is its answer, and is not
/// read here: a peer that is quick to answer is not taken for one that
/// replied too soon, and what it sent is still there to read.
async fn upload<S, E>(
    send: &mut ProtocolSendStream,
    replies: &mut Reader,
    pieces: S,
    sent: &AtomicBool,
) -> Result<(), Stopped>
where
    S: Stream<Item = Result<Vec<u8>, E>>,
    E: Display,
{
    let raced = {
        let sending = pin!(send_pieces(send, pieces, sent));
        let reply = pin!(replies.read::<Reply>());
        match select(sending, reply).await {
            Either::Left((done, _)) => done,
            Either::Right((reply, _)) => {
                let sent = sent.load(Ordering::Relaxed);
                Err(match reply {
                    Ok(reply) => Stopped::Replied(reply, sent),
                    Err(error) => Stopped::Read(error, sent),
                })
            }
        }
    };
    raced?;
    let sent = sent.load(Ordering::Relaxed);
    write(send, &Upload::End, sent, true).await
}

async fn send_pieces<S, E>(
    send: &mut ProtocolSendStream,
    pieces: S,
    sent: &AtomicBool,
) -> Result<(), Stopped>
where
    S: Stream<Item = Result<Vec<u8>, E>>,
    E: Display,
{
    let mut pieces = pin!(pieces);
    while let Some(piece) = pieces.next().await {
        let piece = piece
            .map_err(|error| Stopped::Source(error.to_string(), sent.load(Ordering::Relaxed)))?;
        for part in piece.chunks(CHUNK) {
            sent.store(true, Ordering::Relaxed);
            let part = serde_bytes::Bytes::new(part);
            write(send, &Upload::Chunk(part), true, false).await?;
        }
    }
    Ok(())
}

async fn write(
    send: &mut ProtocolSendStream,
    message: &Upload<'_>,
    sent: bool,
    ended: bool,
) -> Result<(), Stopped> {
    let error = match p2p::rt::time::timeout(WRITE_LIMIT, frame::write(send, message)).await {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(error)) => Some(error),
        Err(_) => None,
    };
    Err(Stopped::Write { error, sent, ended })
}

impl RpcExport {
    /// The next piece of the backup, or `None` once the peer said it is whole.
    /// A failure of the peer, such as a refusal, is an error once and ends the
    /// export; a stream cut before its end is an error, never a shorter file.
    /// A call that is dropped before it is done, in a timeout or a `select`,
    /// loses nothing.
    pub async fn next(&mut self) -> Option<Result<Vec<u8>, CallError>> {
        if self.over {
            return None;
        }
        let read = match self.first.take() {
            Some(reply) => Ok(reply),
            None => self.replies.read::<Reply>().await,
        };
        let piece = self.piece(read);
        if !matches!(piece, Some(Ok(_))) {
            self.over = true;
        }
        piece
    }

    /// What a read of the next reply came to.
    fn piece(&mut self, read: Result<Reply, FrameError>) -> Option<Result<Vec<u8>, CallError>> {
        self.started |= read.is_ok();
        match read {
            Ok(Reply::Chunk(piece)) => Some(Ok(piece.into_vec())),
            Ok(Reply::End) => None,
            Ok(Reply::Error(failure)) => Some(Err(CallError::Refused(failure))),
            Ok(_) => Some(Err(self.client.no_answer("a malformed message", None))),
            Err(error) => Some(Err(self.client.lost_reading(
                error,
                false,
                self.started,
                &self.replies,
            ))),
        }
    }
}

#[cfg(test)]
#[path = "backup_client_tests.rs"]
mod tests;
