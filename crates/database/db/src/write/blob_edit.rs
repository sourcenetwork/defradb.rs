//! A new `Blob` value made from an old one and the bytes that change.

use defra_core::RequestContext;

use crate::database::DB;
use crate::error::{Error, Result};
use crate::read::blob_seek::BlobSeekReader;
use crate::write::blob_stream::BlobStream;
use crate::write::blob_writer::WrittenBlob;

/// How much of the old value is copied at once.
const STEP: u64 = 256 * 1024;

pub struct BlobEdit {
    base: BlobSeekReader,
    stream: BlobStream,
    resume: u64,
}

impl DB {
    /// Opens a writer for `field` of `collection` that starts with `base[..at]` and
    /// ends with `base[resume..]`. `base` was opened for this caller, so it may be read.
    pub async fn edit_blob(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
        base: BlobSeekReader,
        at: u64,
        resume: u64,
    ) -> Result<BlobEdit> {
        let stream = self.write_blob(context, collection, field).await?;
        BlobEdit::open(base, stream, at, resume).await
    }
}

impl BlobEdit {
    /// Starts the value of `stream` with `base[..at]`; it will end with `base[resume..]`.
    pub async fn open(
        mut base: BlobSeekReader,
        mut stream: BlobStream,
        at: u64,
        resume: u64,
    ) -> Result<Self> {
        let size = base.size();
        if at > resume || resume > size {
            return Err(Error::BlobEditOutside { at, resume, size });
        }
        copy(&mut base, &mut stream, 0, at).await?;
        Ok(Self {
            base,
            stream,
            resume,
        })
    }

    /// Adds bytes between the two kept parts.
    pub async fn write(&mut self, chunk: Vec<u8>) -> Result<()> {
        self.stream.write(chunk).await
    }

    /// Adds the rest of the old value and answers the new one's identity and root.
    pub async fn finish(self) -> Result<WrittenBlob> {
        let BlobEdit {
            mut base,
            mut stream,
            resume,
        } = self;
        let size = base.size();
        copy(&mut base, &mut stream, resume, size).await?;
        stream.finish().await
    }
}

async fn copy(
    base: &mut BlobSeekReader,
    stream: &mut BlobStream,
    from: u64,
    to: u64,
) -> Result<()> {
    base.seek(from);
    while base.position() < to {
        let left = to - base.position();
        let bytes = base.read(STEP.min(left)).await?;
        if bytes.is_empty() {
            return Err(Error::other(format!(
                "the old value ended at byte {} before byte {to}",
                base.position()
            )));
        }
        stream.write(bytes).await?;
    }
    Ok(())
}
