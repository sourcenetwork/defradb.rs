//! Uploads of `Blob` values that arrive in parts.
//! Model: `proofs/tla/BlobUpload.tla`.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use defra_core::RequestContext;
use rapidhash::fast::RandomState;
use regolith::sync::{ArrayQueue, HopscotchMap};
use web_time::Instant;

use crate::database::DB;
use crate::error::Result;
use crate::write::blob_claim::uploader;
use crate::write::blob_cut;
use crate::write::blob_kept::KeptUploads;
use crate::write::blob_writer::{BlobWriter, WrittenBlob};

/// The most uploads open at once; each holds up to one piece in memory.
pub const MAX_OPEN: usize = 256;
/// How long an upload nobody touches stays open.
pub const IDLE_AGE: Duration = Duration::from_secs(60);
/// Beginning an upload looks for idle ones at most this often.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BlobUploadError {
    #[error("upload not found: {0}")]
    NotFound(String),
    #[error(
        "upload is over its declared size. Upload: {upload}, Received: {received}, Size: {size}"
    )]
    OverSize {
        upload: String,
        received: u64,
        size: u64,
    },
    #[error(
        "part does not start where the upload is. Upload: {upload}, Received: {received}, Start: {start}"
    )]
    WrongStart {
        upload: String,
        received: u64,
        start: u64,
    },
    #[error("another part of the upload is arriving. Upload: {0}")]
    Busy(String),
    #[error("upload is not complete. Upload: {upload}, Received: {received}, Size: {size}")]
    Incomplete {
        upload: String,
        received: u64,
        size: u64,
    },
    #[error("upload already committed. Upload: {0}")]
    Committed(String),
    #[error("too many uploads are open. Limit: {0}")]
    TooMany(usize),
    #[error("field is not a Blob. Field: {collection}.{field}")]
    NotBlob { collection: String, field: String },
}

/// How far an upload got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadProgress {
    pub upload: String,
    pub received: u64,
    pub size: u64,
}

/// One of the [`MAX_OPEN`] places, given back when dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What an uncommitted upload holds.
struct Open {
    writer: BlobWriter,
    _slot: Slot,
}

struct Upload {
    uploader: String,
    size: u64,
    /// Empty while a part arrives or a commit runs, so there is one at a time.
    open: ArrayQueue<Open>,
    received: AtomicU64,
    opened: Instant,
    /// Milliseconds from `opened` to the last use.
    touched: AtomicU64,
    committed: AtomicBool,
    /// Aborted: a part still arriving must not put its writer back.
    ended: AtomicBool,
}

impl Upload {
    fn touch(&self) {
        let now = u64::try_from(self.opened.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.touched.fetch_max(now, Ordering::AcqRel);
    }

    fn unused_for(&self) -> Duration {
        let touched = Duration::from_millis(self.touched.load(Ordering::Acquire));
        self.opened.elapsed().saturating_sub(touched)
    }

    fn take(&self, id: &str) -> Result<Open> {
        if let Some(open) = self.open.pop() {
            return Ok(open);
        }
        if self.committed.load(Ordering::Acquire) {
            return Err(BlobUploadError::Committed(id.to_owned()).into());
        }
        Err(BlobUploadError::Busy(id.to_owned()).into())
    }

    fn put_back(&self, open: Open) {
        self.received
            .store(open.writer.received(), Ordering::Release);
        self.touch();
        // Only the one who took the writer puts it back, so there is room.
        drop(self.open.push(open));
        // An abort in between found nothing to drop.
        if self.ended.load(Ordering::SeqCst) {
            drop(self.open.pop());
        }
    }

    /// Drops the writer now: the map may keep the upload itself for a while.
    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        drop(self.open.pop());
    }

    fn over_size(&self, id: &str, received: u64) -> crate::error::Error {
        BlobUploadError::OverSize {
            upload: id.to_owned(),
            received,
            size: self.size,
        }
        .into()
    }
}

/// The uploads of a database that are open or were committed lately. They live
/// in memory: a restart ends them.
pub struct BlobUploads {
    uploads: HopscotchMap<String, Arc<Upload>, RandomState>,
    open: Arc<AtomicUsize>,
    kept: Arc<KeptUploads>,
    idle_age: Option<Duration>,
    started: Instant,
    /// Milliseconds from `started` to the last sweep.
    swept: AtomicU64,
}

impl Default for BlobUploads {
    fn default() -> Self {
        Self {
            uploads: HopscotchMap::with_hasher(RandomState::default()),
            open: Arc::default(),
            kept: Arc::default(),
            idle_age: Some(IDLE_AGE),
            started: Instant::now(),
            swept: AtomicU64::new(0),
        }
    }
}

/// The Blob writer for `field` of `collection`, when the caller may write a
/// document there and the field is a Blob.
pub(crate) async fn writer_for(
    db: &DB,
    context: &RequestContext,
    collection: &str,
    field: &str,
) -> Result<BlobWriter> {
    let found = db.get_collection(collection)?;
    // The permission a create and an update need.
    db.check_collection_or_node_access_as(
        context,
        found.as_ref().map(|found| found.collection_id()),
        acp::nac::NodePermission::DocumentUpdate,
    )
    .await?;
    let found = db.require_collection(collection)?;
    let Some(described) = found
        .schema()
        .fields
        .iter()
        .find(|described| described.name == field && described.kind.is_blob())
    else {
        return Err(BlobUploadError::NotBlob {
            collection: collection.to_owned(),
            field: field.to_owned(),
        }
        .into());
    };
    let sizes = blob_cut::sizes(described.pieces.as_ref())?;
    BlobWriter::new(db.piece_store().clone(), sizes)
}

impl BlobUploads {
    /// Ends an upload nobody used for `idle_age`; `None` never does.
    pub fn with_idle_age(mut self, idle_age: Option<Duration>) -> Self {
        self.idle_age = idle_age;
        self
    }

    /// Begins an upload of `size` bytes for `field` of `collection`.
    pub async fn begin(
        &self,
        db: &DB,
        context: &RequestContext,
        collection: &str,
        field: &str,
        size: u64,
    ) -> Result<UploadProgress> {
        let writer = writer_for(db, context, collection, field).await?;
        let slot = self.slot()?;

        let id = hex::encode(rand::random::<[u8; 16]>());
        let queue = ArrayQueue::new(1);
        drop(queue.push(Open {
            writer,
            _slot: slot,
        }));
        let upload = Upload {
            uploader: uploader(context).to_owned(),
            size,
            open: queue,
            received: AtomicU64::new(0),
            opened: Instant::now(),
            touched: AtomicU64::new(0),
            committed: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        };
        self.uploads.insert(id.clone(), Arc::new(upload));
        Ok(UploadProgress {
            upload: id,
            received: 0,
            size,
        })
    }

    /// Lets `len` bytes from `start` in. The next part waits until this one is dropped.
    pub fn part(
        &self,
        context: &RequestContext,
        upload: &str,
        start: u64,
        len: u64,
    ) -> Result<UploadPart> {
        let found = self.find(context, upload)?;
        let open = found.take(upload)?;
        let received = open.writer.received();
        // Dropped on a refusal below, it puts the writer back.
        let mut part = UploadPart {
            id: upload.to_owned(),
            upload: found,
            open: Some(open),
            end: received,
        };
        match start.checked_add(len) {
            Some(end) if end <= part.upload.size => part.end = end,
            _ => return Err(part.upload.over_size(upload, received)),
        }
        if start != received {
            return Err(BlobUploadError::WrongStart {
                upload: upload.to_owned(),
                received,
                start,
            }
            .into());
        }
        Ok(part)
    }

    pub fn progress(&self, context: &RequestContext, upload: &str) -> Result<UploadProgress> {
        let found = self.find(context, upload)?;
        Ok(UploadProgress {
            upload: upload.to_owned(),
            received: found.received.load(Ordering::Acquire),
            size: found.size,
        })
    }

    /// Ends the value and records who uploaded it, so that they may name it.
    pub async fn commit(&self, context: &RequestContext, upload: &str) -> Result<WrittenBlob> {
        let found = self.find(context, upload)?;
        let open = found.take(upload)?;
        let received = open.writer.received();
        if received != found.size {
            let size = found.size;
            found.put_back(open);
            return Err(BlobUploadError::Incomplete {
                upload: upload.to_owned(),
                received,
                size,
            }
            .into());
        }
        let mut ending = Ending {
            uploads: self,
            id: upload,
            committed: false,
        };
        let Open { writer, _slot } = open;
        let hold = writer.pieces_hold();
        let written = writer.finish_upload(&found.uploader).await?;
        self.kept.keep(&found.uploader, written.id, hold);
        found.touch();
        found.committed.store(true, Ordering::Release);
        ending.committed = true;
        Ok(written)
    }

    /// Forgets the upload. The pieces it stored are named by no document.
    pub fn abort(&self, context: &RequestContext, upload: &str) -> Result<()> {
        let found = self.find(context, upload)?;
        self.uploads.remove(upload);
        found.end();
        Ok(())
    }

    /// The upload, if the caller began it and it is not idle.
    fn find(&self, context: &RequestContext, upload: &str) -> Result<Arc<Upload>> {
        let found = self
            .uploads
            .get(upload)
            .filter(|found| found.uploader == uploader(context))
            .filter(|found| !self.end_idle(upload, found))
            .ok_or_else(|| BlobUploadError::NotFound(upload.to_owned()))?;
        found.touch();
        Ok(found)
    }

    /// The finished uploads no document names yet.
    pub(crate) fn kept(&self) -> Arc<KeptUploads> {
        Arc::clone(&self.kept)
    }

    fn slot(&self) -> Result<Slot> {
        let now = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let last = self.swept.load(Ordering::Acquire);
        let due = u128::from(now.saturating_sub(last)) >= SWEEP_EVERY.as_millis()
            && self
                .swept
                .compare_exchange(last, now, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        if due {
            self.sweep();
        }
        if let Some(slot) = self.free_slot() {
            return Ok(slot);
        }
        self.sweep();
        self.free_slot()
            .ok_or_else(|| BlobUploadError::TooMany(MAX_OPEN).into())
    }

    fn free_slot(&self) -> Option<Slot> {
        self.open
            .try_update(Ordering::AcqRel, Ordering::Acquire, |open| {
                (open < MAX_OPEN).then_some(open + 1)
            })
            .ok()
            .map(|_| Slot(Arc::clone(&self.open)))
    }

    /// Ends every idle upload, and lets go of the finished ones that grew old.
    pub(crate) fn sweep(&self) {
        self.kept.end_older(self.idle_age.unwrap_or(IDLE_AGE));
        for (id, upload) in self.uploads.iter() {
            self.end_idle(&id, &upload);
        }
    }

    /// Ends the upload if nobody used it for the idle age. One whose writer is
    /// out has a part arriving, however long ago that began.
    fn end_idle(&self, id: &str, upload: &Upload) -> bool {
        if upload.committed.load(Ordering::Acquire) {
            // Kept only to answer a second commit, so it goes even where idle uploads stay.
            let old = upload.unused_for() >= self.idle_age.unwrap_or(IDLE_AGE);
            if old {
                self.uploads.remove(id);
            }
            return old;
        }
        let Some(idle_age) = self.idle_age else {
            return false;
        };
        if upload.unused_for() < idle_age {
            return false;
        }
        // Holding the writer, no part can begin between the check and the end.
        let Some(open) = upload.open.pop() else {
            return false;
        };
        if upload.unused_for() < idle_age {
            upload.put_back(open);
            return false;
        }
        self.uploads.remove(id);
        upload.end();
        true
    }
}

/// Forgets an upload whose commit failed or was dropped: its writer is gone.
struct Ending<'uploads> {
    uploads: &'uploads BlobUploads,
    id: &'uploads str,
    committed: bool,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.uploads.uploads.remove(self.id);
        }
    }
}

/// A part that is arriving. Dropped early, it leaves an upload that goes on
/// from the byte it reached.
pub struct UploadPart {
    id: String,
    upload: Arc<Upload>,
    open: Option<Open>,
    /// The first byte past the part.
    end: u64,
}

impl UploadPart {
    /// Adds `bytes`, or none of them when they reach past the part's end.
    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let Some(open) = self.open.as_mut() else {
            return Err(BlobUploadError::Busy(self.id.clone()).into());
        };
        let received = open.writer.received();
        if bytes.len() as u64 > self.end.saturating_sub(received) {
            return Err(self.upload.over_size(&self.id, received));
        }
        let written = open.writer.write(bytes).await;
        self.upload
            .received
            .store(open.writer.received(), Ordering::Release);
        self.upload.touch();
        written
    }

    pub fn progress(&self) -> UploadProgress {
        UploadProgress {
            upload: self.id.clone(),
            received: self.upload.received.load(Ordering::Acquire),
            size: self.upload.size,
        }
    }
}

impl Drop for UploadPart {
    fn drop(&mut self) {
        if let Some(open) = self.open.take() {
            self.upload.put_back(open);
        }
    }
}
