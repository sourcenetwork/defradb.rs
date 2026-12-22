//! BM25 reads the selected version, rebuild marker and postings together.

use query::error::{QueryError, Result};
use rapidhash::RapidHashMap;

use crate::collection::loader::load_collection_for_fulltext;
use crate::txn::DbTxn;

pub(super) async fn search(
    txn: &DbTxn,
    collection_name: &str,
    field_name: &str,
    query: &str,
    candidates: Option<&[u64]>,
) -> Result<RapidHashMap<String, f64>> {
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
    let scores = index
        .search_scored_within(&datastore, query, candidates)
        .await
        .map_err(|e| QueryError::execution(format!("fulltext search error: {e}")))?;
    crate::docid::map::resolve_doc_id_scores(&systemstore, scores)
        .await
        .map_err(|e| QueryError::execution(format!("doc ID resolution error: {e}")))
}
