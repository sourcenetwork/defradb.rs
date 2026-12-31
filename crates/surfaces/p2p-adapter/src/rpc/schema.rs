//! The operations on collections, indexes, lenses and views: each runs the
//! function the HTTP route runs, from `db::client::serve` or the client, and
//! answers its JSON.

use db::client::serve;
use db::client::wire::PurgeDocumentsBody;
use defra_core::RequestContext;
use query::error::ErrorAnswer;
use schema::CollectionSelector;
use serde::Serialize;

use super::dispatch::{failed as failed_query, json, live, txn_id, RpcService};
use super::frame::{Failure, Operation};

fn failed(error: db::Error) -> Failure {
    ErrorAnswer::from(&error).into()
}

/// The context of an operation that runs in the transaction the call names,
/// when it names one.
pub(super) fn in_txn(
    context: &RequestContext,
    txn: Option<String>,
) -> Result<RequestContext, Failure> {
    match txn {
        Some(id) => Ok(context.clone().with_txn(Some(txn_id(&id)?))),
        None => Ok(context.clone()),
    }
}

/// Refuses a call that names a transaction, for an operation that has no
/// form in one. Over HTTP a truncate that names one applies at once or, with
/// a filter, is refused; the other routes ignore the transaction header.
pub(super) fn outside_txn(txn: &Option<String>, operation: &str) -> Result<(), Failure> {
    match txn {
        Some(_) => Err(Failure::new(
            400,
            format!("{operation} cannot run in a transaction"),
        )),
        None => Ok(()),
    }
}

pub(super) fn answer<T>(result: Result<T, ErrorAnswer>) -> Result<Vec<u8>, Failure>
where
    T: Serialize,
{
    json(&result.map_err(Failure::from)?)
}

pub(super) fn done(result: Result<(), ErrorAnswer>) -> Result<Vec<u8>, Failure> {
    result.map_err(Failure::from)?;
    Ok(Vec::new())
}

impl RpcService {
    /// The JSON answer of the schema operation `operation`, empty where the
    /// HTTP route answers without a body.
    pub(super) async fn run_schema(
        &self,
        context: &RequestContext,
        txn: Option<String>,
        operation: Operation,
    ) -> Result<Vec<u8>, Failure> {
        live(context)?;
        let executor = self.executor.as_ref();
        let client = self.client.as_ref();
        match operation {
            Operation::AddCollection { sdl, if_missing } => {
                let context = in_txn(context, txn)?;
                let if_exists = db::client::wire::if_exists(if_missing);
                let collections = match context.txn() {
                    Some(_) => executor
                        .add_collection_as(&context, &sdl, if_exists)
                        .await
                        .map_err(failed_query)?,
                    None => client
                        .add_collection(&context, &sdl, if_exists)
                        .await
                        .map_err(failed)?,
                };
                json(&collections)
            }
            Operation::GetCollections {
                name,
                version_id,
                collection_id,
                get_inactive,
            } => {
                let context = in_txn(context, txn)?;
                let selector = CollectionSelector::selecting(
                    None,
                    name,
                    version_id,
                    collection_id,
                    get_inactive.unwrap_or(false),
                );
                answer(serve::get_collections(executor, &context, &selector).await)
            }
            Operation::PatchCollections { patch, migration } => {
                let context = in_txn(context, txn)?;
                done(serve::patch_collections(executor, &context, patch, migration).await)
            }
            Operation::SetActiveCollection { version_id } => {
                let context = in_txn(context, txn)?;
                done(serve::set_active_collection(executor, &context, &version_id).await)
            }
            Operation::TruncateCollection { name, filter } => {
                let outside =
                    || outside_txn(&txn, "truncating a collection").map(|()| context.clone());
                serve::truncate_collection(executor, &name, filter.into_filter(), outside).await?;
                json(&())
            }
            Operation::PurgeDocuments { name, doc_ids } => {
                let body = PurgeDocumentsBody { doc_ids };
                let purged =
                    serve::purge_documents(executor, &name, &body, || in_txn(context, txn)).await?;
                json(&purged)
            }
            Operation::CollectionExists { name } => {
                outside_txn(&txn, "checking a collection")?;
                answer(serve::collection_exists(client, context, &name).await)
            }
            Operation::DeleteCollectionVersions { version_ids } => {
                outside_txn(&txn, "deleting collection versions")?;
                let deleted = serve::delete_collection_versions(client, context, version_ids).await;
                deleted.map_err(Failure::from)?;
                json(&serde_json::json!({}))
            }
            Operation::DeleteCollections { names, active_only } => {
                let names = serve::CollectionNames::check(names)?;
                outside_txn(&txn, "deleting collections")?;
                done(serve::delete_collections(client, context, names, active_only).await)
            }
            Operation::PruneHistory { name } => {
                let context = in_txn(context, txn)?;
                answer(serve::prune_history(client, &context, &name).await)
            }
            Operation::ListActions => {
                outside_txn(&txn, "listing actions")?;
                answer(serve::list_actions(client, context).await)
            }
            Operation::CreateIndex { collection, index } => {
                let created =
                    serve::create_index(client, &collection, &index, || in_txn(context, txn))
                        .await?;
                json(&created)
            }
            Operation::ListIndexes { collection } => match collection {
                Some(collection) => {
                    let listed =
                        serve::list_indexes(client, &collection, || in_txn(context, txn)).await?;
                    json(&listed)
                }
                None => {
                    let context = in_txn(context, txn)?;
                    answer(serve::list_all_indexes(client, &context).await)
                }
            },
            Operation::DeleteIndex { collection, name } => {
                serve::delete_index(client, &collection, &name, || in_txn(context, txn)).await?;
                Ok(Vec::new())
            }
            Operation::AddEncryptedIndex {
                collection,
                field_name,
            } => {
                let context = in_txn(context, txn)?;
                answer(serve::add_encrypted_index(client, &context, &collection, field_name).await)
            }
            Operation::ListEncryptedIndexes { collection } => {
                let context = in_txn(context, txn)?;
                answer(serve::encrypted_indexes(client, &context, &collection).await)
            }
            Operation::ListAllEncryptedIndexes => {
                let context = in_txn(context, txn)?;
                answer(serve::all_encrypted_indexes(client, &context).await)
            }
            Operation::DeleteEncryptedIndex { collection, field } => {
                let context = in_txn(context, txn)?;
                done(serve::delete_encrypted_index(client, &context, &collection, &field).await)
            }
            Operation::SetMigration { config } => {
                let context = in_txn(context, txn)?;
                answer(serve::set_migration(executor, &context, &config).await)
            }
            Operation::AddLens { lens } => {
                let context = in_txn(context, txn)?;
                answer(serve::add_lens(executor, &context, &lens).await)
            }
            Operation::ListLenses => {
                let context = in_txn(context, txn)?;
                answer(serve::list_lenses(executor, &context).await)
            }
            Operation::AddView {
                query,
                sdl,
                transform,
            } => {
                let context = in_txn(context, txn)?;
                let views = client
                    .add_view(&context, &query, &sdl, transform.as_deref())
                    .await
                    .map_err(failed)?;
                json(&views)
            }
            Operation::RefreshViews {
                name,
                names,
                version_id,
                collection_id,
                get_inactive,
            } => {
                let context = in_txn(context, txn)?;
                let selector = CollectionSelector::selecting(
                    names,
                    name,
                    version_id,
                    collection_id,
                    get_inactive.unwrap_or(false),
                );
                client
                    .refresh_views(&context, selector)
                    .await
                    .map_err(failed)?;
                json(&serde_json::json!({}))
            }
            Operation::GcDownsampleHistories { names } => {
                outside_txn(&txn, "collecting downsample histories")?;
                client
                    .gc_downsample_histories(context, names)
                    .await
                    .map_err(failed)?;
                json(&serde_json::json!({}))
            }
            Operation::Access(_)
            | Operation::Network(_)
            | Operation::Node(_)
            | Operation::StoreBackup(_)
            | Operation::Graphql { .. }
            | Operation::BeginTransaction { .. }
            | Operation::CommitTransaction
            | Operation::DiscardTransaction
            | Operation::TransactionOutcome => Err(Failure::new(
                500,
                "not an operation on collections, indexes, lenses or views",
            )),
        }
    }
}
