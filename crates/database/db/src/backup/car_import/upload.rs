//! The two ends of a running import: the [`BackupUpload`] its caller sends
//! the file through, and the [`Input`] the import task reads it from.
//!
//! The caller pushes: each push waits while the channel holds [`CHUNKS`]
//! chunks the task has not read, so the caller never runs ahead of the
//! restore by more than that. The task answers twice at most: `Ready` once
//! the import is allowed, then how it ended. A task that ends early sets
//! `ended`, and so does one cancelled where it stands, since a dropped
//! [`Input`] sets it: a push waiting for room hears it instead of waiting
//! forever, where a send into a channel no task reads would complete and
//! drop its chunk. The task may answer the caller's end before the send
//! that carried it returns, so [`BackupUpload::finish`] takes the answer it
//! finds before it sends another. A caller that drops its upload drops the
//! chunk sender, and the task, reading for the next chunk, stops.

use std::sync::Arc;

use bytes::Bytes;
use futures::future::{select, Either};
use regolith::sync::{bounded, BoundedReceiver, BoundedSender, Event};

use crate::backup::BackupError;

/// How many chunks wait for the import task at most: the frames in flight an
/// import allows.
pub const CHUNKS: usize = 4;

/// What the caller sends.
pub(super) enum Upload {
    /// The next bytes of the file.
    Bytes(Bytes),
    /// The file ended.
    End,
    /// The caller stopped sending the file before its end, for an error of
    /// its own: the import settles its completed documents without recording
    /// the archive.
    Stop,
    /// The sender stopped reading and is waiting for the task to stop. The
    /// task takes it ahead of any chunk still queued.
    Abort,
}

/// What the import task tells its caller.
enum Reply {
    /// The import is allowed: the file may follow.
    Ready,
    /// The file is restored and its import recorded.
    Done,
}

/// A backup import's file, sent a chunk at a time while the import restores
/// it.
///
/// The import runs as a task on the database's pool; this handle only holds
/// the channel ends, so it may be used from any thread. Dropping it before
/// [`Self::finish`] stops the import where it is: what it merged stays
/// merged, and running the import again finishes it
/// (`defra.backup.car.import.resume`).
pub struct BackupUpload {
    chunks: BoundedSender<Upload>,
    replies: BoundedReceiver<crate::Result<Reply>>,
    ended: Arc<Event>,
    aborting: Arc<Event>,
}

impl std::fmt::Debug for BackupUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupUpload")
            .field("ended", &self.ended.is_set())
            .finish_non_exhaustive()
    }
}

/// The import task's end: where it reads the file from.
pub(super) struct Input {
    chunks: BoundedReceiver<Upload>,
    replies: BoundedSender<crate::Result<Reply>>,
    ended: Arc<Event>,
    aborting: Arc<Event>,
}

impl Drop for Input {
    /// The task is gone, cancelled where it stood or ended: a push waiting
    /// for room hears it, and one whose chunk went into a channel nothing
    /// reads is an error, not a success.
    fn drop(&mut self) {
        self.ended.set();
    }
}

/// An upload and the input it feeds.
pub(super) fn channel() -> (BackupUpload, Input) {
    let (chunk_sender, chunks) = bounded(CHUNKS);
    let (replies, reply_receiver) = bounded(2);
    let ended = Arc::new(Event::new());
    let aborting = Arc::new(Event::new());
    (
        BackupUpload {
            chunks: chunk_sender,
            replies: reply_receiver,
            ended: Arc::clone(&ended),
            aborting: Arc::clone(&aborting),
        },
        Input {
            chunks,
            replies,
            ended,
            aborting,
        },
    )
}

/// The largest file [`BackupUpload::gathering`] holds.
#[cfg(any(test, feature = "testing"))]
const GATHERED: usize = 64 << 20;

/// What [`BackupUpload::gathering`] hands the whole file to; its answer is
/// the import's.
#[cfg(any(test, feature = "testing"))]
pub trait GatherCallback: FnOnce(Vec<u8>) -> crate::Result<()> + Send + 'static {}

#[cfg(any(test, feature = "testing"))]
impl<CallbackImplementation> GatherCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(Vec<u8>) -> crate::Result<()> + Send + 'static
{
}

impl BackupUpload {
    /// An upload whose file is gathered whole and handed to `keep` once it
    /// ends, `keep`'s answer the import's: for a test double with no store
    /// behind it. A file over `GATHERED` bytes is refused.
    #[cfg(any(test, feature = "testing"))]
    pub fn gathering<F>(keep: F) -> Self
    where
        F: GatherCallback,
    {
        let (upload, input) = channel();
        crate::database::spawn::spawn_task(None, "db::backup_gather", async move {
            let mut file = Vec::new();
            let outcome = loop {
                match input.next().await {
                    Some(Upload::Bytes(bytes)) if file.len() + bytes.len() > GATHERED => {
                        break Err(BackupError::Corrupt(format!(
                            "a gathered backup holds {GATHERED} bytes at most"
                        ))
                        .into())
                    }
                    Some(Upload::Bytes(bytes)) => file.extend_from_slice(&bytes),
                    Some(Upload::End) => break keep(file),
                    Some(Upload::Stop) | Some(Upload::Abort) | None => {
                        break Err(BackupError::ImportStopped.into())
                    }
                }
            };
            input.end(outcome);
        });
        upload
    }

    /// Waits for the import to be authorized: every refusal arrives here,
    /// before any byte of the file is sent.
    pub(super) async fn ready(&mut self) -> crate::Result<()> {
        match self.replies.recv_async().await {
            Some(Ok(Reply::Ready)) => Ok(()),
            Some(Err(error)) => Err(error),
            Some(Ok(Reply::Done)) | None => Err(BackupError::ImportStopped.into()),
        }
    }

    /// Hands the import the next bytes of the file, of any length, waiting
    /// while it is behind. An error is the import's failure: it stopped, and
    /// the rest of the file is not read.
    pub async fn push(&mut self, bytes: impl Into<Bytes>) -> crate::Result<()> {
        self.send(Upload::Bytes(bytes.into())).await
    }

    /// Stops the import where it is and waits until its task has settled what
    /// it can and ended. The archive is not recorded as imported. The chunks
    /// still queued are dropped, not restored: a caller that aborts because it
    /// may no longer be served has nothing more of its file restored once the
    /// chunk the task is on is done.
    pub async fn abort(self) {
        if self.ended.is_set() {
            return;
        }
        self.aborting.set();
        let send = std::pin::pin!(self.chunks.send_async(Upload::Abort));
        let ended = std::pin::pin!(self.ended.wait());
        let _ = select(send, ended).await;
        self.ended.wait().await;
    }

    /// Ends the file and waits for the import to finish restoring it.
    pub async fn finish(mut self) -> crate::Result<()> {
        // The import may answer before the end's send returns, or before it
        // is sent: what it answered is the file's outcome, and an end that
        // then finds the task gone must not hide it.
        if let Some(answered) = self.replies.try_recv() {
            return match answered {
                Ok(Reply::Done) => Ok(()),
                Ok(Reply::Ready) => Err(BackupError::ImportStopped.into()),
                Err(error) => Err(error),
            };
        }
        let sent = self.send(Upload::End).await;
        match self.replies.recv_async().await {
            Some(Ok(Reply::Done)) => Ok(()),
            Some(Err(error)) => Err(error),
            Some(Ok(Reply::Ready)) | None => Err(sent
                .err()
                .unwrap_or_else(|| BackupError::ImportStopped.into())),
        }
    }

    /// Stops the import before its file ended and waits for the task to
    /// settle the documents whose records were complete. Best-effort: a task
    /// that already ended needs nothing, and the caller keeps its own error.
    pub async fn stop(mut self) {
        if self.send(Upload::Stop).await.is_ok() {
            let _ = self.replies.recv_async().await;
        }
    }

    /// Waits until the import task has ended before its file did, and says
    /// why. A caller that takes the file from a source of its own races this
    /// against that source, so a refusal reaches a peer that is still
    /// sending, not after the rest of the file.
    pub async fn stopped(&mut self) -> crate::Error {
        self.ended.wait().await;
        self.failure()
    }

    async fn send(&mut self, upload: Upload) -> crate::Result<()> {
        if self.ended.is_set() {
            return Err(self.failure());
        }
        // A send into a channel no task reads completes at once, its value
        // dropped. Only [`Input`]'s drop says so, and it alone: a task that
        // reads this chunk ends it later, so its answer must not be read as
        // one that ended before it.
        let sent = {
            let send = std::pin::pin!(self.chunks.send_async(upload));
            let ended = std::pin::pin!(self.ended.wait());
            matches!(select(send, ended).await, Either::Left(_))
        };
        match sent {
            true => Ok(()),
            false => Err(self.failure()),
        }
    }

    /// Why the import task ended before reading everything sent: its error,
    /// when all it sent is how it ended, else that it stopped.
    fn failure(&mut self) -> crate::Error {
        match self.replies.try_recv() {
            Some(Err(error)) => error,
            _ => BackupError::ImportStopped.into(),
        }
    }
}

impl Input {
    /// The import may go on: its caller starts sending the file.
    pub(super) fn ready(&self) {
        let _ = self.replies.try_send(Ok(Reply::Ready));
    }

    /// The next thing the caller sent, `None` once it dropped its upload. An
    /// abort is taken ahead of the chunks queued before it.
    pub(super) async fn next(&self) -> Option<Upload> {
        if self.aborting.is_set() {
            return Some(Upload::Abort);
        }
        let next = self.chunks.recv_async().await;
        match (&next, self.aborting.is_set()) {
            (Some(Upload::Bytes(_)), true) => Some(Upload::Abort),
            _ => next,
        }
    }

    /// Tells the caller how the import ended; a push waiting for room
    /// returns.
    pub(super) fn end(&self, outcome: crate::Result<()>) {
        let _ = self.replies.try_send(outcome.map(|()| Reply::Done));
        self.ended.set();
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    /// A push whose chunk a cancelled task never read is the import's
    /// failure, not a success: the channel takes it and drops it, since no
    /// task is left to read it, and the upload says so.
    #[test]
    fn a_push_into_a_channel_a_cancelled_task_left_is_an_error() {
        workers::block_on(async {
            let (mut upload, input) = channel();
            input.ready();
            assert!(upload.ready().await.is_ok());
            // The task is cancelled where it stands, its turn over.
            drop(input);
            assert!(upload.push(vec![1u8, 2]).await.is_err());
            assert!(upload.finish().await.is_err());
        })
        .unwrap();
    }

    /// An abort is taken ahead of the chunks queued before it: none of them
    /// reaches the restore afterwards.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
    fn an_abort_overtakes_the_chunks_queued_before_it() {
        workers::block_on(async {
            let (mut upload, input) = channel();
            input.ready();
            assert!(upload.ready().await.is_ok());
            for _ in 0..CHUNKS {
                upload.push(vec![1u8; 4]).await.unwrap();
            }
            // The queue is full and the task is behind: the abort, polled
            // first, waits for room and has already said it is aborting.
            let reader = async {
                let mut taken = 0;
                loop {
                    match input.next().await {
                        Some(Upload::Bytes(_)) => taken += 1,
                        Some(Upload::Abort) => break,
                        _ => panic!("the caller sent nothing else"),
                    }
                }
                input.end(Ok(()));
                taken
            };
            let (_, taken) = futures::future::join(upload.abort(), reader).await;
            assert_eq!(taken, 0, "chunks queued before the abort were restored");
        })
        .unwrap();
    }

    /// The task pops the caller's end and ends before the caller's send
    /// returns, so the answer is waiting when the caller next looks: the
    /// restored file is the finish's answer, not a stopped import. The
    /// channel state is the one a task that read the end and answered
    /// leaves.
    #[test]
    fn a_finish_whose_answer_is_already_waiting_restores() {
        workers::block_on(async {
            let (mut upload, input) = channel();
            input.ready();
            assert!(upload.ready().await.is_ok());
            input.end(Ok(()));
            assert!(upload.finish().await.is_ok());
        })
        .unwrap();
    }
}
