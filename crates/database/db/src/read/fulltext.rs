//! BM25 reads the selected version, rebuild marker and postings together.

use query::error::{QueryError, Result};
use rapidhash::RapidHashMap;

use crate::collection::loader::load_collection_for_fulltext;
use crate::txn::DbTxn;

/// The score of each match, by document ID.
pub(super) async fn search(
    txn: &DbTxn,
    collection_name: &str,
    field_name: &str,
    query: &str,
    candidates: Option<&[u64]>,
) -> Result<RapidHashMap<String, f64>> {
    let scores = matches(txn, collection_name, field_name, query, candidates).await?;
    let systemstore = txn
        .systemstore()
        .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
    crate::docid::map::resolve_doc_id_scores(&systemstore, scores)
        .await
        .map_err(|e| QueryError::execution(format!("doc ID resolution error: {e}")))
}

/// The score of each match, by short ID.
pub(super) async fn matches(
    txn: &DbTxn,
    collection_name: &str,
    field_name: &str,
    query: &str,
    candidates: Option<&[u64]>,
) -> Result<RapidHashMap<u64, f64>> {
    let systemstore = txn
        .systemstore()
        .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
    let collection = load_collection_for_fulltext(txn, &systemstore, collection_name).await?;
    let index = collection
        .fulltext_index_for_query(field_name)?
        .ok_or_else(|| {
            QueryError::execution(format!(
            "fulltext index for field '{field_name}' not found on collection '{collection_name}'"
        ))
        })?;
    let datastore = txn
        .datastore()
        .map_err(|e| QueryError::execution(format!("failed to get datastore: {e}")))?;
    index
        .search_scored_within(&datastore, query, candidates)
        .await
        .map_err(|e| QueryError::execution(format!("fulltext search error: {e}")))
}
