//! The writer an embedding program feeds a `Blob` value to.

use std::sync::Arc;

use defra_core::RequestContext;

use crate::database::DB;
use crate::error::{Error, Result};
use crate::write::blob_claim::uploader;
use crate::write::blob_kept::KeptUploads;
use crate::write::blob_upload;
use crate::write::blob_writer::{BlobWriter, WrittenBlob};

/// Takes a value in chunks and answers what it is when it ends. Every chunk is
/// written on the database's pool, so the caller may live on any executor.
pub struct BlobStream {
    pool: Option<workers::Pool>,
    writer: Option<BlobWriter>,
    uploader: String,
    kept: Arc<KeptUploads>,
}

impl DB {
    /// Opens a writer for `field` of `collection`. The value it ends with may be
    /// named by a write of the same identity.
    pub async fn write_blob(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<BlobStream> {
        let writer = blob_upload::writer_for(self, context, collection, field).await?;
        Ok(BlobStream {
            pool: self.pool().cloned(),
            writer: Some(writer),
            uploader: uploader(context).to_owned(),
            kept: self.blob_uploads().kept(),
        })
    }
}

impl BlobStream {
    /// Stores the value encrypted. Only before its first byte.
    pub(crate) fn sealed(mut self) -> Result<Self> {
        let writer = self.writer.take().ok_or(Error::BlobWriterClosed)?;
        self.writer = Some(writer.sealed()?);
        Ok(self)
    }

    /// A failed write ends the value: a later call reports the writer as closed.
    pub async fn write(&mut self, chunk: Vec<u8>) -> Result<()> {
        let Some(mut writer) = self.writer.take() else {
            return Err(Error::BlobWriterClosed);
        };
        let (writer, written) = crate::database::spawn::spawn_reported(
            self.pool.as_ref(),
            "db::blob_stream",
            async move {
                let written = writer.write(&chunk).await;
                (writer, written)
            },
        )
        .await
        .map_err(|_| Error::other("the blob writer ended without reporting"))?;
        written?;
        self.writer = Some(writer);
        Ok(())
    }

    /// Ends the value and answers its identity and root.
    pub async fn finish(mut self) -> Result<WrittenBlob> {
        let Some(writer) = self.writer.take() else {
            return Err(Error::BlobWriterClosed);
        };
        let uploader = self.uploader.clone();
        let kept = Arc::clone(&self.kept);
        crate::database::spawn::spawn_reported(self.pool.as_ref(), "db::blob_stream", async move {
            let hold = writer.pieces_hold();
            let written = writer.finish_upload(&uploader).await?;
            kept.keep(&uploader, written.id, hold);
            Ok(written)
        })
        .await
        .map_err(|_| Error::other("the blob writer ended without reporting"))?
    }
}
