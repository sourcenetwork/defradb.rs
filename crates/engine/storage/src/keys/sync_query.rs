//! The keys of a sync query: its registration in the systemstore, and its
//! log, root record, member index and backfill record in the datastore.
//!
//! A query is named by its collection's root ID and the short ID the
//! registration gave it, so a query registered again after a removal starts
//! with keys of its own.

use crate::corekv::AppendLog;

/// The systemstore prefix of every collection's sync query registrations.
pub const SYNC_QUERY_REGISTRY_PREFIX: &[u8] = b"/sq/reg/";

/// Where one collection's sync query registrations are:
/// `/sq/reg/<collection root ID>`. Every write to the collection reads it.
pub fn sync_query_registry_key(collection_root_id: u32) -> Vec<u8> {
    let mut key = SYNC_QUERY_REGISTRY_PREFIX.to_vec();
    key.extend_from_slice(collection_root_id.to_string().as_bytes());
    key
}

/// The commit-ordered log of documents one sync query's tree owes an update:
/// `/sqlog/<collection root ID>/<query short ID>/head` and `.../row/<position>`.
pub fn sync_query_log(collection_root_id: u32, query: u32) -> AppendLog {
    let base = format!("/sqlog/{collection_root_id}/{query}/");
    AppendLog::new(
        format!("{base}head").into_bytes(),
        format!("{base}row/").into_bytes(),
    )
}

/// Where one sync query's tree root, coverage and superseded roots are:
/// `/sqroot/<collection root ID>/<query short ID>`.
pub fn sync_query_root_key(collection_root_id: u32, query: u32) -> Vec<u8> {
    format!("/sqroot/{collection_root_id}/{query}").into_bytes()
}

/// The prefix of one sync query's member index.
pub fn sync_query_member_prefix(collection_root_id: u32, query: u32) -> Vec<u8> {
    format!("/sqm/{collection_root_id}/{query}/").into_bytes()
}

/// Where the member index names a document in one sync query's tree:
/// `/sqm/<collection root ID>/<query short ID>/<doc short ID as 8 big-endian
/// bytes>`, holding the document's ID, which a purge takes out of the
/// short-ID mapping.
pub fn sync_query_member_key(collection_root_id: u32, query: u32, doc_short_id: u64) -> Vec<u8> {
    let mut key = sync_query_member_prefix(collection_root_id, query);
    key.extend_from_slice(&doc_short_id.to_be_bytes());
    key
}

/// Where one sync query's backfill keeps its place until it is done:
/// `/sqfill/<collection root ID>/<query short ID>`.
pub fn sync_query_fill_key(collection_root_id: u32, query: u32) -> Vec<u8> {
    format!("/sqfill/{collection_root_id}/{query}").into_bytes()
}

/// The prolly tree ID of one sync query: the collection root ID and the query
/// short ID, each four big-endian bytes.
pub fn sync_query_tree_id(collection_root_id: u32, query: u32) -> [u8; 8] {
    let mut id = [0; 8];
    id[..4].copy_from_slice(&collection_root_id.to_be_bytes());
    id[4..].copy_from_slice(&query.to_be_bytes());
    id
}
