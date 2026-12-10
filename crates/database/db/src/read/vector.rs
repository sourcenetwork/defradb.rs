//! The one vector-index lookup every `DocFetcher` shares.

use datastore::NamespaceView;
use query::fetcher::VectorSearchOptions;
use storage::corekv::Store;

use crate::collection::loader::get_collection_with_lazy_load_query;
use crate::collection::Collection;
use crate::index::vector::engine::diskann::CodeCaches;
use crate::index::vector::index::VectorIndex;
use crate::index::vector::store::NodeId;
use crate::txn::DbTxn;

pub(crate) async fn search_in_txn<S>(
    txn: &DbTxn<S>,
    collection_name: &str,
    index_id: u32,
    query_vector: &[f64],
    k: usize,
    options: VectorSearchOptions<'_>,
) -> query::error::Result<query::fetcher::VectorCandidates>
where
    S: Store + 'static,
{
    let (collection, datastore, _) =
        get_collection_with_lazy_load_query(txn, collection_name).await?;
    search_vector_index(
        &collection,
        &datastore,
        txn.vector_codes(),
        index_id,
        query_vector,
        k,
        options,
    )
    .await
}

/// Resolve `index_id` against the collection and search it.
///
/// Both halves of this must agree with the rest of the engine or the search
/// reads an empty namespace and returns nothing: the short id is
/// `resolved_root_id()`, which is what every write site indexes under, and the
/// descriptor comes from the queryable set, which is what the planner was
/// allowed to route to. A copy of this that resolves either differently is a
/// silent no-results bug.
pub(crate) async fn search_vector_index(
    collection: &Collection,
    datastore: &NamespaceView,
    codes: &CodeCaches,
    index_id: u32,
    query_vector: &[f64],
    k: usize,
    VectorSearchOptions { effort, excluded }: VectorSearchOptions<'_>,
) -> query::error::Result<query::fetcher::VectorCandidates> {
    let execution = query::error::QueryError::execution;

    let desc = collection
        .queryable_indexes()
        .iter()
        .find(|index| index.id == index_id && index.is_vector())
        .cloned()
        .ok_or_else(|| execution(format!("no queryable vector index with id {index_id}")))?;

    let index = VectorIndex::try_new(collection.resolved_root_id(), desc)
        .map_err(|e| execution(format!("vector index: {e}")))?
        .with_code_caches(codes);

    let mut view = datastore.clone();
    // Excluded ids are skipped where they are read, not walked around: the
    // index still traverses them to reach the chunks behind them.
    let hits = match excluded {
        Some(excluded) => {
            index
                .search_where_counted(&mut view, query_vector, k, effort, &|id: NodeId| {
                    !excluded.contains(&id.0)
                })
                .await
        }
        None => {
            index
                .search_counted(&mut view, query_vector, k, effort)
                .await
        }
    };
    hits.map(|(hits, index_reads)| query::fetcher::VectorCandidates {
        short_ids: hits.into_iter().map(|hit| hit.id.0).collect(),
        index_reads,
    })
    .map_err(|e| {
        execution(format!(
            "vector search: {}",
            crate::index::error::detail(&e)
        ))
    })
}
