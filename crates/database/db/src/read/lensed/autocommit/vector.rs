//! Vector index lookup for LensedAutoCommitFetcher.

use storage::corekv::Store;

use super::LensedAutoCommitFetcher;

impl<S> LensedAutoCommitFetcher<S>
where
    S: Store + 'static,
{
    pub(super) async fn vector_search_impl(
        &self,
        collection_name: &str,
        index_id: u32,
        query_vector: &[f64],
        k: usize,
        effort: Option<usize>,
        include_pending: bool,
    ) -> query::error::Result<query::fetcher::VectorCandidates> {
        let collection = self
            .db
            .get_collection(collection_name)
            .map_err(|e| query::error::QueryError::execution(format!("db error: {}", e)))?
            .ok_or_else(|| query::error::QueryError::collection_not_found(collection_name))?;

        let txn = self.db.new_txn(true).await.map_err(|e| {
            query::error::QueryError::execution(format!("failed to create txn: {}", e))
        })?;

        let datastore = txn.datastore().map_err(|e| {
            query::error::QueryError::execution(format!("failed to get datastore: {}", e))
        })?;

        let hits = crate::read::vector::search_vector_index(
            &collection,
            &datastore,
            self.db.vector_codes(),
            index_id,
            query_vector,
            crate::read::vector::VectorSearchParams {
                k,
                effort,
                include_pending,
            },
        )
        .await;

        let _ = txn.discard();
        hits
    }
}
