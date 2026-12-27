//! Feed for an upload part that a surface writes a chunk at a time.

use crate::error::Error;
use crate::write::blob_upload::{UploadPart, UploadProgress};

/// A part of an upload, fed a chunk at a time. Each chunk is written on the
/// database's pool, so the caller may live on the network edge.
pub struct BlobPart {
    pool: Option<workers::Pool>,
    part: Option<UploadPart>,
}

impl BlobPart {
    pub fn new(pool: Option<workers::Pool>, part: UploadPart) -> Self {
        Self {
            pool,
            part: Some(part),
        }
    }

    /// Dropped while a chunk is written, the chunk still lands and the upload
    /// stays usable.
    pub async fn write(&mut self, chunk: Vec<u8>) -> crate::Result<()> {
        let Some(mut part) = self.part.take() else {
            return Err(stopped());
        };
        let written = crate::database::spawn::spawn_reported(
            self.pool.as_ref(),
            "db::blob_part",
            async move {
                let written = part.write(&chunk).await;
                (part, written)
            },
        );
        let (part, written) = written.await.map_err(|_| stopped())?;
        self.part = Some(part);
        written
    }

    pub fn progress(&self) -> Option<UploadProgress> {
        self.part.as_ref().map(UploadPart::progress)
    }
}

fn stopped() -> Error {
    Error::other("the blob part ended without reporting")
}
