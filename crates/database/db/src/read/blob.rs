//! Bytes of a Blob value read only through the document that owns its pieces.

use query::fetcher::{BlobReadError, BlobRequest};

use crate::database::DB;

/// `request`'s bytes if `request.doc_id` owns the pieces of the value's root.
pub(crate) async fn owned_bytes(
    systemstore: &datastore::NamespaceView,
    pieces: &storage::stores::piece_store::PieceStore,
    request: &BlobRequest,
) -> Result<Vec<u8>, BlobReadError> {
    let root = request.source.root();
    let owned = crate::docid::map::owns_pieces(systemstore, &root, &request.doc_id)
        .await
        .map_err(|error| BlobReadError::Storage(storage::Error::Other(error.to_string())))?;
    if !owned {
        return Err(BlobReadError::NotHere);
    }
    query::fetcher::read_blob_bytes(pieces, request.source, request.offset, request.len)
        .await
        .map_err(|error| {
            if error.is_missing_piece() {
                BlobReadError::NotHere
            } else {
                BlobReadError::Storage(error)
            }
        })
}

/// `request`'s bytes against what has committed, with no transaction of its own.
pub(crate) async fn committed_bytes(
    db: &DB,
    request: &BlobRequest,
) -> Result<Vec<u8>, BlobReadError> {
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| BlobReadError::Storage(storage::Error::Other(error.to_string())))?;
    let result = match txn.systemstore() {
        Ok(systemstore) => owned_bytes(&systemstore, db.piece_store(), request).await,
        Err(error) => Err(BlobReadError::Storage(storage::Error::Other(
            error.to_string(),
        ))),
    };
    let _ = txn.discard();
    result
}
