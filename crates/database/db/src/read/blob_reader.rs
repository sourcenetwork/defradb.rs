//! Reads a Blob value by range, bringing the pieces it lacks from peers.

use std::sync::Arc;

use query::blob_handle::{BlobHandle, BlobHandleBody};
use query::error::QueryError;
use query::fetcher::{BlobFetch, BlobFetched, BlobHeld, BlobMissing, BlobRequest, BlobSource};

use crate::error::{Error, Result};
use crate::DB;

/// How often one read may ask peers: the list, its pieces, and once more for a
/// piece that went away in between.
const FETCHES: usize = 3;

pub struct BlobReader {
    pub(crate) db: Arc<DB>,
    pub(crate) handle: BlobHandle,
}

impl BlobReader {
    pub fn new(db: Arc<DB>, handle: BlobHandle) -> Self {
        Self { db, handle }
    }

    pub fn size(&self) -> u64 {
        self.handle.size
    }

    pub fn hash(&self) -> &str {
        &self.handle.hash
    }

    /// `len` bytes from `offset`, fewer where the value ends. Runs no
    /// transaction while it waits for a peer.
    pub async fn read(&self, offset: u64, len: u64) -> Result<Vec<u8>> {
        let end = offset.saturating_add(len).min(self.handle.size);
        if offset >= end {
            return Ok(Vec::new());
        }
        let source = match &self.handle.body {
            BlobHandleBody::Inline(bytes) => {
                let held = bytes.get(offset as usize..end as usize);
                return held.map(<[u8]>::to_vec).ok_or_else(|| self.offline(None));
            }
            BlobHandleBody::Stored(source) => *source,
        };
        let request = BlobRequest {
            doc_id: self.handle.doc_id.clone(),
            source,
            offset,
            len: end - offset,
        };
        for _ in 0..FETCHES {
            match self.held(&request).await? {
                BlobHeld::Here(bytes) => return Ok(bytes),
                BlobHeld::NotHere(missing) => self.bring(&request, source, missing).await?,
            }
        }
        match self.held(&request).await? {
            BlobHeld::Here(bytes) => Ok(bytes),
            BlobHeld::NotHere(_) => Err(self.offline(None)),
        }
    }

    /// Reads on the database's pool, so the caller may live on the network edge.
    async fn held(&self, request: &BlobRequest) -> Result<BlobHeld<Vec<u8>>> {
        let db = Arc::clone(&self.db);
        let request = request.clone();
        let read =
            crate::database::spawn::spawn_reported(self.db.pool(), "db::blob_reader", async move {
                crate::read::blob::committed_bytes(&db, &request).await
            });
        let read = read
            .await
            .map_err(|_| Error::other("the blob read ended without reporting"))?;
        read.map_err(Error::QueryBoundary)
    }

    async fn bring(
        &self,
        request: &BlobRequest,
        source: BlobSource,
        missing: BlobMissing,
    ) -> Result<()> {
        let Some(supply) = self.db.blob_supply() else {
            return Err(self.offline(None));
        };
        let (source, sealed) = source.name();
        let wanted = BlobFetch {
            doc_id: request.doc_id.clone(),
            field: self.handle.field.clone(),
            source,
            sealed,
            offset: request.offset,
            len: request.len,
            missing,
        };
        match supply.bring(&wanted).await {
            BlobFetched::Here => Ok(()),
            BlobFetched::Unavailable { version } => Err(self.offline(version)),
            BlobFetched::Failed(reason) => Err(Error::QueryBoundary(QueryError::BlobPieceRead {
                field: self.handle.field.clone(),
                source: storage::Error::Other(reason),
            })),
        }
    }

    fn offline(&self, version: Option<String>) -> Error {
        Error::QueryBoundary(QueryError::BlobNotLocal {
            field: self.handle.field.clone(),
            version,
        })
    }
}
