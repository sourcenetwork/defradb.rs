//! The two ends of a running export: the [`BackupStream`] its caller reads
//! the file from, and the [`Output`] the export task writes it to.
//!
//! The caller pulls: the task hands over a page of the file (the frames the
//! writer closed) only once asked for one, so it holds at most one page and
//! never runs ahead of a slow reader. Both channels are bounded: the caller
//! asks for one page at a time, so one pull waits at most, and the task
//! answers each pull once, with at most a failure after it (or after `Ready`)
//! unread, so two replies wait at most. A caller that drops its stream drops
//! the pull sender, and the task, waiting for the next pull, ends; before the
//! file starts, the task asks [`Output::gone`] at each document instead.

use std::collections::VecDeque;
use std::sync::Arc;

use regolith::sync::{bounded, BoundedReceiver, BoundedSender, Event};

use crate::backup::BackupError;

/// What the export task tells its caller.
pub(super) enum Reply {
    /// The export is allowed and its documents are whole: the file follows.
    Ready,
    /// The next bytes of the file.
    Page(Vec<Vec<u8>>),
    /// The file ended with its trailer and seek table.
    Done,
}

/// A backup export's file, read a chunk at a time as the export writes it.
///
/// The export runs as a task on the database's pool; this handle only holds
/// the two channel ends, so it may be read from any thread. Dropping it stops
/// the export.
pub struct BackupStream {
    pulls: BoundedSender<()>,
    replies: BoundedReceiver<crate::Result<Reply>>,
    pending: VecDeque<Vec<u8>>,
    ended: bool,
    gone: Arc<Event>,
}

impl std::fmt::Debug for BackupStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BackupStream")
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl Drop for BackupStream {
    fn drop(&mut self) {
        self.gone.set();
    }
}

/// The export task's end: where it writes the file's bytes.
pub(super) struct Output {
    pulls: BoundedReceiver<()>,
    replies: BoundedSender<crate::Result<Reply>>,
    gone: Arc<Event>,
}

/// The caller asked for no more of the file: the export stops.
#[derive(Debug)]
pub(super) struct Gone;

/// A stream and the output that feeds it.
pub(super) fn channel() -> (BackupStream, Output) {
    let (pull_sender, pulls) = bounded(1);
    let (replies, reply_receiver) = bounded(2);
    let gone = Arc::new(Event::new());
    (
        BackupStream {
            pulls: pull_sender,
            replies: reply_receiver,
            pending: VecDeque::new(),
            ended: false,
            gone: Arc::clone(&gone),
        },
        Output {
            pulls,
            replies,
            gone,
        },
    )
}

impl BackupStream {
    /// A stream of `bytes`, a file already whole: for a client that holds
    /// one, such as a test double.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let (mut stream, _output) = channel();
        stream.pending.push_back(bytes);
        stream.ended = true;
        stream
    }

    /// A stream of `bytes` that then fails, as an export that fails after its
    /// first byte does: for a test of what a caller leaves behind then.
    #[cfg(any(test, feature = "testing"))]
    pub fn cut_after(bytes: Vec<u8>) -> Self {
        let (mut stream, output) = channel();
        stream.pending.push_back(bytes);
        output.fail(BackupError::Stopped.into());
        stream
    }

    /// Waits for the export to be authorized and its documents checked:
    /// every refusal arrives here, before any byte of the file.
    pub(super) async fn ready(&mut self) -> crate::Result<()> {
        match self.replies.recv_async().await {
            Some(Ok(Reply::Ready)) => Ok(()),
            Some(Err(error)) => {
                self.ended = true;
                Err(error)
            }
            Some(Ok(Reply::Page(_) | Reply::Done)) | None => {
                self.ended = true;
                Err(BackupError::Stopped.into())
            }
        }
    }

    /// The file's next bytes, `None` once it ended whole. An error ends the
    /// file early: the bytes read so far hold no trailer.
    pub async fn next(&mut self) -> crate::Result<Option<Vec<u8>>> {
        loop {
            if let Some(chunk) = self.pending.pop_front() {
                return Ok(Some(chunk));
            }
            if self.ended {
                return Ok(None);
            }
            let _ = self.pulls.try_send(());
            match self.replies.recv_async().await {
                Some(Ok(Reply::Page(chunks))) => self.pending.extend(chunks),
                Some(Ok(Reply::Done)) => self.ended = true,
                Some(Err(error)) => {
                    self.ended = true;
                    return Err(error);
                }
                Some(Ok(Reply::Ready)) | None => {
                    self.ended = true;
                    return Err(BackupError::Stopped.into());
                }
            }
        }
    }

    /// The file as a stream of chunks, for a body that streams it.
    pub fn into_chunks(
        self,
    ) -> impl futures::Stream<Item = crate::Result<Vec<u8>>> + Send + 'static {
        futures::stream::unfold(self, |mut stream| async move {
            match stream.next().await {
                Ok(Some(chunk)) => Some((Ok(chunk), stream)),
                Ok(None) => None,
                Err(error) => Some((Err(error), stream)),
            }
        })
    }
}

impl Output {
    /// Whether the caller dropped its stream: the export, not yet waiting
    /// for a pull, stops.
    pub(super) fn gone(&self) -> Result<(), Gone> {
        match self.gone.is_set() {
            true => Err(Gone),
            false => Ok(()),
        }
    }

    /// Done once the caller has dropped its stream.
    pub(super) async fn gone_wait(&self) {
        self.gone.wait().await;
    }

    /// The export may go on: its caller starts reading.
    pub(super) fn ready(&self) {
        let _ = self.replies.try_send(Ok(Reply::Ready));
    }

    /// Hands `chunks` over once the caller asks for them. Nothing waits when
    /// the writer closed no frame.
    pub(super) async fn push(&self, chunks: Vec<Vec<u8>>) -> Result<(), Gone> {
        if chunks.is_empty() {
            return Ok(());
        }
        self.pulls.recv_async().await.ok_or(Gone)?;
        let _ = self.replies.try_send(Ok(Reply::Page(chunks)));
        Ok(())
    }

    /// Hands over the file's last chunks, then its end.
    pub(super) async fn finish(&self, chunks: Vec<Vec<u8>>) -> Result<(), Gone> {
        self.push(chunks).await?;
        self.pulls.recv_async().await.ok_or(Gone)?;
        let _ = self.replies.try_send(Ok(Reply::Done));
        Ok(())
    }

    /// Ends the file with `error`.
    pub(super) fn fail(&self, error: crate::Error) {
        let _ = self.replies.try_send(Err(error));
    }
}

/// Why the export stopped early.
pub(super) enum Stop {
    /// Its caller stopped reading.
    Gone,
    /// It failed, and its caller hears why.
    Failed(crate::Error),
}

impl From<Gone> for Stop {
    fn from(_: Gone) -> Self {
        Self::Gone
    }
}

impl From<crate::Error> for Stop {
    fn from(error: crate::Error) -> Self {
        Self::Failed(error)
    }
}

impl From<BackupError> for Stop {
    fn from(error: BackupError) -> Self {
        Self::Failed(error.into())
    }
}

impl From<car::Error> for Stop {
    fn from(error: car::Error) -> Self {
        Self::Failed(BackupError::Archive(error).into())
    }
}
