use defra_core::{ActionExecution, RequestContext};
use query::error::ErrorAnswer;
use query::executor::QueryExecutor;
use schema::{CollectionSelector, CollectionVersion};

use super::{answer, query_answer, ContextCallback, Served};
use crate::client::wire::{
    collection_names, patch_text, truncate_filter, CountAnswer, ExistsAnswer, PurgeDocumentsBody,
};
use crate::Client;

/// The collection versions `selector` picks.
pub async fn get_collections(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    selector: &CollectionSelector,
) -> Served<Vec<CollectionVersion>> {
    executor
        .get_collections_as(context, selector)
        .await
        .map_err(query_answer)
}

/// Patches the collections, with the lens that migrates to the new versions.
pub async fn patch_collections(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    patch: serde_json::Value,
    migration: Option<lens::LensConfig>,
) -> Served<()> {
    executor
        .patch_collection_as(context, &patch_text(patch), migration)
        .await
        .map_err(query_answer)
}

/// Makes the collection version `version_id` the active one.
pub async fn set_active_collection(
    executor: &dyn QueryExecutor,
    context: &RequestContext,
    version_id: &str,
) -> Served<()> {
    executor
        .set_active_collection_version_as(context, version_id.trim())
        .await
        .map_err(query_answer)
}

/// Removes the documents of `name` that `filter` matches, every one without
/// a filter. A filter that is null is not one. The filter is checked before
/// `context` is built.
pub async fn truncate_collection<E, C>(
    executor: &dyn QueryExecutor,
    name: &str,
    filter: Option<serde_json::Value>,
    context: C,
) -> Result<(), E>
where
    E: From<ErrorAnswer>,
    C: ContextCallback<E>,
{
    let filter = filter.map(truncate_filter).transpose().map_err(answer)?;
    let context = context()?;
    executor
        .truncate_collection_as(&context, name, filter.as_ref())
        .await
        .map_err(|error| query_answer(error).into())
}

/// Hard-deletes documents by ID. The IDs are checked before `context` is
/// built.
pub async fn purge_documents<E, C>(
    executor: &dyn QueryExecutor,
    name: &str,
    body: &PurgeDocumentsBody,
    context: C,
) -> Result<CountAnswer, E>
where
    E: From<ErrorAnswer>,
    C: ContextCallback<E>,
{
    let doc_ids = body.parse().map_err(answer)?;
    let context = context()?;
    executor
        .purge_by_doc_ids_as(&context, name, &doc_ids)
        .await
        .map(|count| CountAnswer { count })
        .map_err(|error| query_answer(error).into())
}

pub async fn collection_exists(
    client: &dyn Client,
    context: &RequestContext,
    name: &str,
) -> Served<ExistsAnswer> {
    client
        .has_collection(context, name)
        .await
        .map(|exists| ExistsAnswer { exists })
        .map_err(answer)
}

pub async fn delete_collection_versions(
    client: &dyn Client,
    context: &RequestContext,
    version_ids: Vec<String>,
) -> Served<()> {
    client
        .delete_collection_versions(context, version_ids)
        .await
        .map_err(answer)
}

/// The names of the collections a request deletes: each trimmed, an empty one
/// dropped, at least one left.
pub struct CollectionNames(Vec<String>);

impl CollectionNames {
    pub fn check<I, S>(names: I) -> Served<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        collection_names(names).map(Self).map_err(answer)
    }
}

/// Deletes the collections `names` names: every version of each, or only its
/// active one.
pub async fn delete_collections(
    client: &dyn Client,
    context: &RequestContext,
    names: CollectionNames,
    active_only: bool,
) -> Served<()> {
    client
        .delete_collections(context, names.0, active_only)
        .await
        .map_err(answer)
}

/// Prunes each document of `name` to the collection's retention; how many
/// commits went.
pub async fn prune_history(
    client: &dyn Client,
    context: &RequestContext,
    name: &str,
) -> Served<CountAnswer> {
    client
        .prune_history(context, name)
        .await
        .map(|count| CountAnswer { count })
        .map_err(answer)
}

/// The actions still running or ended with an error. Whatever fails is the
/// node's own fault.
pub async fn list_actions(
    client: &dyn Client,
    context: &RequestContext,
) -> Served<Vec<ActionExecution>> {
    client
        .list_actions(context)
        .await
        .map_err(|error| error.internal_answer())
}
