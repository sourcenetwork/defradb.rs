//! The one vector-index lookup every `DocFetcher` shares.

use crate::index::vector::engine::diskann::CodeCaches;
use crate::index::vector::index::VectorIndex;
use datastore::NamespaceView;

use crate::collection::Collection;

/// The knobs one vector-index lookup uses.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VectorSearchParams {
    pub k: usize,
    pub effort: Option<usize>,
    pub include_pending: bool,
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
    params: VectorSearchParams,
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
        .over_collection(collection)
        .with_code_caches(codes);

    let mut view = datastore.clone();
    index
        .search_counted(
            &mut view,
            query_vector,
            params.k,
            params.effort,
            params.include_pending,
        )
        .await
        .map(
            |(hits, index_reads, left_out_pending)| query::fetcher::VectorCandidates {
                short_ids: hits.into_iter().map(|hit| hit.id.0).collect(),
                index_reads,
                left_out_pending,
            },
        )
        .map_err(|e| {
            execution(format!(
                "vector search: {}",
                crate::index::error::detail(&e)
            ))
        })
}
