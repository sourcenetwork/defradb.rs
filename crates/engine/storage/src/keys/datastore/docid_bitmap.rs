use super::super::utils::{encode_uvarint_ascending, SEPARATOR};
use crate::corekv::Key;

const DOCID_BITMAP_KEYSPACE: &[u8] = b"/docid-bitmap/";
const DOCID_BITMAP_BUILT_KEYSPACE: &[u8] = b"/docid-bitmap-built/";

/// One collection's DocID bitmap value.
///
/// Structure: `/docid-bitmap/[CollectionShortID]/`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocIDBitmapKey {
    /// Collection short ID.
    pub collection_short_id: u32,
}

impl DocIDBitmapKey {
    /// Create the bitmap key for one collection.
    pub fn new(collection_short_id: u32) -> Self {
        Self {
            collection_short_id,
        }
    }
}

impl Key for DocIDBitmapKey {
    fn bytes(&self) -> Vec<u8> {
        let mut buf = DOCID_BITMAP_KEYSPACE.to_vec();
        buf = encode_uvarint_ascending(buf, self.collection_short_id as u64);
        buf.push(SEPARATOR);
        buf
    }

    fn to_string(&self) -> String {
        format!("/docid-bitmap/{}/", self.collection_short_id)
    }
}

/// The marker that says a collection's DocID bitmap was rebuilt from its
/// documents at open, so a count may read it.
///
/// Structure: `/docid-bitmap-built/[CollectionShortID]/`
///
/// The bitmap value alone cannot say this: a key that a create wrote is not a
/// bitmap that holds the collection. The marker is written by the rebuild and
/// only by it, and a count that finds none scans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocIDBitmapBuiltKey {
    /// Collection short ID.
    pub collection_short_id: u32,
}

impl DocIDBitmapBuiltKey {
    /// Create the marker key for one collection.
    pub fn new(collection_short_id: u32) -> Self {
        Self {
            collection_short_id,
        }
    }
}

impl Key for DocIDBitmapBuiltKey {
    fn bytes(&self) -> Vec<u8> {
        let mut buf = DOCID_BITMAP_BUILT_KEYSPACE.to_vec();
        buf = encode_uvarint_ascending(buf, self.collection_short_id as u64);
        buf.push(SEPARATOR);
        buf
    }

    fn to_string(&self) -> String {
        format!("/docid-bitmap-built/{}/", self.collection_short_id)
    }
}
