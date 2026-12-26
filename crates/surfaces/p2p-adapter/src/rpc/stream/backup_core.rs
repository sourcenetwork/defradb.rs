//! What a block backup serves from: the core's export as the pieces of a file,
//! the core's import and the spool of a parent chain as places to put an
//! upload's pieces, and the caller's messages as the pieces of an upload.

use std::future::Future;

use db::backup::{BackupStream, BackupUpload};
use db::client::serve::{BackupLimits, ChainUpload, ExportRequest, SentChain, UploadCount};
use defra_pinc::ProtocolRecvStream;
use query::error::ErrorAnswer;
use query::txn::WriteOutcome;

use super::backup_pump::{self, Lost, Piece, Pieces, Sink};
use super::backup_wire::UPLOAD_MESSAGE;
use crate::rpc::frame::{Failure, FrameError, Reader};
use crate::rpc::places::Place;
use crate::rpc::sign_wire::Ask;

/// The core's export, as the pieces of the file.
pub(super) struct Core(pub(super) BackupStream);

impl Pieces for Core {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, Failure> {
        self.0.next().await.map_err(of_db)
    }
}

/// The pieces of an export and the place it holds among the node's backups.
/// The place goes back with the pieces, the moment they are dropped, whatever
/// the frame the export is writing then is waiting for.
pub(super) struct Placed<P> {
    pieces: P,
    _place: Option<Place>,
}

impl<P> Placed<P> {
    pub(super) fn new(pieces: P, place: Option<Place>) -> Self {
        Self {
            pieces,
            _place: place,
        }
    }
}

impl<P> Pieces for Placed<P>
where
    P: Pieces,
{
    fn next(&mut self) -> impl Future<Output = Result<Option<Vec<u8>>, Failure>> + Send {
        self.pieces.next()
    }
}

/// The core's import, which takes the pieces of an upload. A piece counts as
/// having reached the core once the cap accepted it and before it is handed
/// over: a refusal of the first piece restores nothing.
pub(super) struct ImportSink {
    upload: BackupUpload,
    count: UploadCount,
    pushed: bool,
}

impl ImportSink {
    pub(super) fn new(upload: BackupUpload, limits: BackupLimits, length: Option<u64>) -> Self {
        Self {
            upload,
            count: UploadCount::new(limits, length),
            pushed: false,
        }
    }
}

impl Sink for ImportSink {
    type Done = ();
    const CUTTABLE_FINISH: bool = false;

    async fn push(&mut self, bytes: Vec<u8>) -> Result<(), Failure> {
        self.count.take(bytes.len()).map_err(Failure::from)?;
        self.pushed = true;
        self.upload.push(bytes).await.map_err(of_db)
    }

    async fn stopped(&mut self) -> Failure {
        of_db(self.upload.stopped().await)
    }

    fn reached(&self) -> bool {
        self.pushed
    }

    async fn finish(self) -> Result<(), Failure> {
        if let Err(refusal) = self.count.end() {
            self.upload.abort().await;
            return Err(refusal.into());
        }
        self.upload.finish().await.map_err(of_db)
    }

    async fn abort(self) {
        self.upload.abort().await;
    }
}

/// The spool of an incremental export's parent chain.
pub(super) struct ChainSink(pub(super) ChainUpload);

impl Sink for ChainSink {
    type Done = (ExportRequest, SentChain);
    const CUTTABLE_FINISH: bool = true;

    /// A chain past the bound on what the node spools is refused with 413 and
    /// counted.
    async fn push(&mut self, bytes: Vec<u8>) -> Result<(), Failure> {
        self.0.push(&bytes).await.map_err(|refusal| {
            let failure = Failure::from(refusal);
            if failure.status == 413 {
                telemetry::record_p2p_rpc_spool_refused();
            }
            failure
        })
    }

    async fn stopped(&mut self) -> Failure {
        std::future::pending().await
    }

    fn reached(&self) -> bool {
        false
    }

    async fn finish(self) -> Result<Self::Done, Failure> {
        self.0.finish().await.map_err(Failure::from)
    }

    async fn abort(self) {}
}

/// The messages of an upload, as the caller sends them.
pub(super) struct Caller<'a> {
    edge: &'a edge::Edge,
    inbox: Reader<&'a mut ProtocolRecvStream>,
    limits: BackupLimits,
}

impl<'a> Caller<'a> {
    pub(super) fn new(
        edge: &'a edge::Edge,
        recv: &'a mut ProtocolRecvStream,
        limits: BackupLimits,
    ) -> Self {
        Self {
            edge,
            inbox: Reader::new(recv),
            limits,
        }
    }
}

impl backup_pump::Source for Caller<'_> {
    /// The next message of an upload, within the idle limit: a piece or the
    /// end. A message too large or malformed ends it, as does one that is no
    /// upload's, and a piece with nothing in it, which would hold the stream
    /// open past the idle limit for free.
    async fn next(&mut self) -> Result<Piece, Lost> {
        let read = self.inbox.read_within::<Ask>(|| UPLOAD_MESSAGE);
        let read = match self.limits.idle {
            None => read.await,
            Some(idle) => match self.edge.timeout(idle, read).await {
                Ok(read) => read,
                Err(_) => return Err(Lost::Failed(self.limits.idle_refusal().into())),
            },
        };
        match read {
            Ok(Ask::Chunk(bytes)) if bytes.is_empty() => Err(Lost::Failed(Failure::new(
                400,
                "invalid P2P RPC message: a piece of a backup holds no bytes",
            ))),
            Ok(Ask::Chunk(bytes)) => Ok(Piece::Chunk(bytes.into_vec())),
            Ok(Ask::End) => Ok(Piece::End),
            Ok(Ask::Signatures(_)) => Err(Lost::Failed(Failure::new(
                400,
                "invalid P2P RPC message: signatures are no part of a backup",
            ))),
            Err(error @ FrameError::TooLarge(..)) => {
                Err(Lost::Failed(Failure::new(413, error.to_string())))
            }
            Err(error @ FrameError::Codec(_)) => {
                Err(Lost::Failed(Failure::new(400, error.to_string())))
            }
            // The caller ended its half without the end message: a cut upload
            // is no whole one, and it is still there to be told so.
            Err(FrameError::Stream(defra_pinc::Error::UnexpectedEof { .. })) => Err(Lost::Failed(
                Failure::new(400, "the upload ended before its end message"),
            )),
            Err(FrameError::Stream(_)) => Err(Lost::Gone),
        }
    }
}

pub(super) fn of_db(error: db::Error) -> Failure {
    Failure::from(ErrorAnswer::from(&error))
}

/// `failure` with what is known of the import it ends: `indeterminate` once
/// a piece went to the core, whatever the core says of its own write (earlier
/// batches are stored), and until then what the failure says, `aborted` when it
/// says nothing.
pub(super) fn of_import(failure: Failure, pushed: bool) -> Failure {
    let outcome = match pushed {
        true => WriteOutcome::Indeterminate,
        false => failure.outcome.unwrap_or(WriteOutcome::Aborted),
    };
    Failure {
        outcome: Some(outcome),
        ..failure
    }
}

#[cfg(test)]
#[path = "backup_core_tests.rs"]
mod tests;
