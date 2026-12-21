//! The query that fills a stored view.

use std::sync::Arc;

use query::{DocFetcher, QueryRunner};
use rapidhash::RapidHashSet;
use schema::CollectionVersion;

use crate::error::{Error, Result};

/// Runs `view`'s query live through `fetcher` and returns its output, one
/// serialized item per row, in the order the query returns them.
///
/// `collections` are the node's collection versions; only those active and
/// bound to a registered name (`registered`) resolve the query, because a
/// patch derived from an inactive sibling can leave a displaced definition
/// marked active. The view itself runs live, not from what it stores.
pub async fn run_view_query<F>(
    fetcher: F,
    view: &CollectionVersion,
    collections: &[CollectionVersion],
    registered: &RapidHashSet<String>,
    lenses: Arc<dyn lens::TransformStore>,
) -> Result<Vec<Vec<u8>>>
where
    F: DocFetcher + 'static,
{
    let Some(query_source) = &view.query else {
        return Ok(Vec::new());
    };

    let live_collections: Vec<CollectionVersion> = collections
        .iter()
        .filter(|col| col.is_active && registered.contains(&col.version_id))
        .cloned()
        .map(|mut col| {
            if col.name == view.name {
                col.view_storage = schema::ViewStorage::OnDemand;
            }
            col
        })
        .collect();

    let query_str = format!(
        "query {{ {} {{ {} }} }}",
        view.name,
        crate::selection::cache_selection(view, &query_source.query)?
    );

    let runner = QueryRunner::new(fetcher, live_collections).with_lens_store(lenses);
    let results = runner
        .execute_query(&query_str)
        .await
        .map_err(Error::Query)?;

    let rows = results
        .get(&view.name)
        .and_then(|value| value.as_array())
        .ok_or_else(|| Error::InvalidResult(view.name.clone()))?
        .iter()
        .map(serde_json::to_vec)
        .collect::<serde_json::Result<_>>()
        .map_err(Error::SerializeItem)?;
    Ok(rows)
}
