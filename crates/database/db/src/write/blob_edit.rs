//! A new `Blob` value made from an old one and the bytes that change.

use std::sync::Arc;

use defra_core::RequestContext;
use query::blob_handle::BlobHandleBody;
use query::fetcher::BlobSource;

use crate::database::DB;
use crate::error::{Error, Result};
use crate::read::blob_reader::BlobReader;
use crate::read::blob_seek::BlobSeekReader;
use crate::write::blob_cut::stays_sealed;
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
        base: BlobSeekReader,
        mut stream: BlobStream,
        at: u64,
        resume: u64,
    ) -> Result<Self> {
        let size = base.size();
        if at > resume || resume > size {
            return Err(Error::BlobEditOutside { at, resume, size });
        }
        if is_encrypted(base.reader()).await? {
            stream = stream.sealed()?;
        }
        let mut base = base.with_read_ahead_until(at);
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
            base,
            mut stream,
            resume,
        } = self;
        let size = base.size();
        let mut base = base.with_read_ahead_until(size);
        copy(&mut base, &mut stream, resume, size).await?;
        stream.finish().await
    }
}

/// Whether the plain bytes of the value must not reach the piece store. A small value
/// sits in its document, so only the document's heads tell for it.
async fn is_encrypted(base: &BlobReader) -> Result<bool> {
    let BlobReader { db, handle } = base;
    if matches!(handle.body, BlobHandleBody::Stored(BlobSource::Sealed(_))) {
        return Ok(true);
    }
    let Some((collection, field)) = handle.field.rsplit_once('.') else {
        return Ok(true);
    };
    // Encrypting is always safe, so a value nobody can place is encrypted.
    let Some(collection) = db.get_collection(collection)? else {
        return Ok(true);
    };
    let doc_id = document::DocID::from_string(&handle.doc_id)?;
    let (field, pool) = (field.to_owned(), db.pool());
    let db = Arc::clone(db);
    crate::database::spawn::spawn_reported(pool, "db::blob_edit", async move {
        stays_sealed(&db, &collection, &doc_id, &field).await
    })
    .await
    .map_err(|_| Error::other("the blob edit ended without reporting"))?
    .map_err(Error::QueryBoundary)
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
