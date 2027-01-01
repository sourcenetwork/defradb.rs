//! What a reader inside the node needs to read a Blob value it was allowed to see.

use base64::Engine;
use serde_json::Value as JsonValue;

use crate::document::HANDLE;
use crate::error::{QueryError, Result};
use crate::fetcher::BlobSource;

/// One version of a Blob value of one document. Holding one is the permission
/// to read the value, so it never leaves the process.
#[derive(Debug, Clone)]
pub struct BlobHandle {
    pub doc_id: String,
    /// `Collection.field`, as errors name it.
    pub field: String,
    pub hash: String,
    pub size: u64,
    pub body: BlobHandleBody,
}

#[derive(Debug, Clone)]
pub enum BlobHandleBody {
    Inline(Vec<u8>),
    Stored(BlobSource),
}

impl BlobHandle {
    /// The handle a row carries in `value`, `None` when the field has no value.
    pub(crate) fn from_row(doc_id: &str, field: &str, value: &JsonValue) -> Result<Option<Self>> {
        if value.is_null() {
            return Ok(None);
        }
        let unreadable = || QueryError::BlobBytesInPieces {
            field: field.to_owned(),
        };
        let source = value.get(HANDLE).ok_or_else(unreadable)?;
        let text = |name: &str| source.get(name).and_then(JsonValue::as_str);
        let hash = text("hash").ok_or_else(unreadable)?.to_owned();
        let size = source
            .get("size")
            .and_then(JsonValue::as_u64)
            .ok_or_else(unreadable)?;
        let body = if let Some(sealed) = text("sealed") {
            BlobHandleBody::Stored(BlobSource::parse(sealed, true)?)
        } else if let Some(root) = text("pieces") {
            BlobHandleBody::Stored(BlobSource::parse(root, false)?)
        } else if let Some(bytes) = text("bytes") {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(bytes)
                .map_err(|_| unreadable())?;
            BlobHandleBody::Inline(bytes)
        } else if size == 0 {
            BlobHandleBody::Inline(Vec::new())
        } else {
            return Err(unreadable());
        };
        Ok(Some(Self {
            doc_id: doc_id.to_owned(),
            field: field.to_owned(),
            hash,
            size,
            body,
        }))
    }
}
