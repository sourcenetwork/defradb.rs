//! The two ends of a running import: the [`BackupUpload`] its caller sends
//! the file through, and the [`Input`] the import task reads it from.
//!
//! The caller pushes: each push waits while the channel holds [`CHUNKS`]
//! chunks the task has not read, so the caller never runs ahead of the
//! restore by more than that. The task answers twice at most: `Ready` once
//! the import is allowed, then how it ended. A task that ends early sets
//! `ended`, so a push waiting for room hears it instead of waiting forever;
//! a caller that drops its upload drops the chunk sender, and the task,
//! reading for the next chunk, stops.

use std::sync::Arc;

use bytes::Bytes;
use futures::future::{select, Either};
use regolith::sync::{bounded, BoundedReceiver, BoundedSender, Event};

use crate::backup::BackupError;

/// How many chunks wait for the import task at most.
const CHUNKS: usize = 4;

/// What the caller sends.
pub(super) enum Upload {
    /// The next bytes of the file.
    Bytes(Bytes),
    /// The file ended.
    End,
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
}

/// An upload and the input it feeds.
pub(super) fn channel() -> (BackupUpload, Input) {
    let (chunk_sender, chunks) = bounded(CHUNKS);
    let (replies, reply_receiver) = bounded(2);
    let ended = Arc::new(Event::new());
    (
        BackupUpload {
            chunks: chunk_sender,
            replies: reply_receiver,
            ended: Arc::clone(&ended),
        },
        Input {
            chunks,
            replies,
            ended,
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
                    None => break Err(BackupError::ImportStopped.into()),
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

    /// Ends the file and waits for the import to finish restoring it.
    pub async fn finish(mut self) -> crate::Result<()> {
        self.send(Upload::End).await?;
        match self.replies.recv_async().await {
            Some(Ok(Reply::Done)) => Ok(()),
            Some(Err(error)) => Err(error),
            Some(Ok(Reply::Ready)) | None => Err(BackupError::ImportStopped.into()),
        }
    }

    async fn send(&mut self, upload: Upload) -> crate::Result<()> {
        if self.ended.is_set() {
            return Err(self.failure());
        }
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

    /// Why the import task ended before reading everything sent.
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

    /// The next thing the caller sent, `None` once it dropped its upload.
    pub(super) async fn next(&self) -> Option<Upload> {
        self.chunks.recv_async().await
    }

    /// Tells the caller how the import ended; a push waiting for room
    /// returns.
    pub(super) fn end(&self, outcome: crate::Result<()>) {
        let _ = self.replies.try_send(outcome.map(|()| Reply::Done));
        self.ended.set();
    }
}
