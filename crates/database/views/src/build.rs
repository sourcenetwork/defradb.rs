//! The query that fills a stored view.

use std::sync::Arc;

use defra_core::view_block::check_output_depth;
use query::{DocFetcher, QueryRunner};
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// Runs `view`'s query live through `fetcher` and returns its output, one
/// serialized item per row, in the query's order, docID last.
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
    let rows = run(fetcher, view, collections, registered, lenses, false, true).await?;
    rows.iter().map(output_bytes).collect()
}

/// The bytes a build carries one output document as. An output nested too
/// deep to be stored is refused here, while it is still a value: the JSON
/// parser that reads the bytes back has a limit of its own, and its error
/// names neither the view's depth nor the limit
/// (`defra.view.settings.storage.nesting`).
fn output_bytes(output: &Value) -> Result<Vec<u8>> {
    check_output_depth(output)?;
    serde_json::to_vec(output).map_err(Error::SerializeItem)
}

/// Runs `view`'s query as [`run_view_query`] does, and returns each output
/// with the docID of the source document it came from. Only a Single view's
/// outputs each come from one source document. With `ordered` they come in the
/// view's order, for a build that stores them as they come
/// (`defra.view.order`); view blocks have an order of their own.
pub async fn run_view_query_by_source<F>(
    fetcher: F,
    view: &CollectionVersion,
    collections: &[CollectionVersion],
    registered: &RapidHashSet<String>,
    lenses: Arc<dyn lens::TransformStore>,
    ordered: bool,
) -> Result<Vec<(String, Vec<u8>)>>
where
    F: DocFetcher + 'static,
{
    let rows = run(
        fetcher,
        view,
        collections,
        registered,
        lenses,
        true,
        ordered,
    )
    .await?;
    rows.into_iter()
        .map(|row| {
            let Value::Object(fields) = row else {
                return Err(Error::OutputWithoutSource(view.name.clone()));
            };
            let mut source = None;
            let output: Map<String, Value> = fields
                .into_iter()
                .filter_map(|(key, value)| {
                    if key == SOURCE {
                        source = value.as_str().map(str::to_string);
                        None
                    } else {
                        Some((key, value))
                    }
                })
                .collect();
            let source = source.ok_or_else(|| Error::OutputWithoutSource(view.name.clone()))?;
            let bytes = output_bytes(&Value::Object(output))?;
            Ok((source, bytes))
        })
        .collect()
}

/// The key a source document's docID is returned under.
const SOURCE: &str = "_docID";

async fn run<F>(
    fetcher: F,
    view: &CollectionVersion,
    collections: &[CollectionVersion],
    registered: &RapidHashSet<String>,
    lenses: Arc<dyn lens::TransformStore>,
    sources: bool,
    ordered: bool,
) -> Result<Vec<Value>>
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

    let mut selection = crate::selection::cache_selection(view, &query_source.query)?;
    if sources {
        selection.push(' ');
        selection.push_str(SOURCE);
    }
    let query_str = format!("query {{ {} {{ {} }} }}", view.name, selection);

    let mut runner = QueryRunner::new(fetcher, live_collections).with_lens_store(lenses);
    if sources {
        runner = runner.with_view_sources();
    }
    if ordered {
        runner = runner.with_ordered_view();
    }
    let results = runner
        .execute_query(&query_str)
        .await
        .map_err(Error::Query)?;

    match results {
        Value::Object(mut results) => match results.remove(&view.name) {
            Some(Value::Array(rows)) => Ok(rows),
            _ => Err(Error::InvalidResult(view.name.clone())),
        },
        _ => Err(Error::InvalidResult(view.name.clone())),
    }
}
