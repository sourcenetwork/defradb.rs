use std::collections::BTreeMap;

use defra_core::RequestContext;

use query::error::ErrorAnswer;

use super::{answer, ContextCallback, Served};
use crate::client::wire::{
    validate_collection_name, validate_index_name, CreateIndexBody, EncryptedIndexAnswer,
    IndexAnswer, ListedIndexAnswer,
};
use crate::Client;

/// A listing's failure: a transaction's own refusals answer as they are, and
/// any other is the node's.
fn listing_failure(error: crate::Error, context: &RequestContext) -> query::error::ErrorAnswer {
    match context.txn().is_some() {
        true => answer(error),
        false => error.internal_answer(),
    }
}

/// Creates the index `body` asks for on `collection`. The request is checked
/// before `context` is built.
pub async fn create_index<E, C>(
    client: &dyn Client,
    collection: &str,
    body: &CreateIndexBody,
    context: C,
) -> Result<IndexAnswer, E>
where
    E: From<ErrorAnswer>,
    C: ContextCallback<E>,
{
    body.validate(collection).map_err(answer)?;
    let context = context()?;
    client
        .create_index(&context, body.request(collection))
        .await
        .map(IndexAnswer::new)
        .map_err(|error| answer(error).into())
}

/// The indexes of `collection`. The name is checked before `context` is
/// built.
pub async fn list_indexes<E, C>(
    client: &dyn Client,
    collection: &str,
    context: C,
) -> Result<Vec<ListedIndexAnswer>, E>
where
    E: From<ErrorAnswer>,
    C: ContextCallback<E>,
{
    validate_collection_name(collection).map_err(answer)?;
    let context = context()?;
    let listings = client
        .list_indexes(&context, Some(collection))
        .await
        .map_err(|error| listing_failure(error, &context))?;
    Ok(listings
        .into_iter()
        .flat_map(ListedIndexAnswer::of_listing)
        .collect())
}

/// Every collection's indexes by collection name, one without any left out.
pub async fn list_all_indexes(
    client: &dyn Client,
    context: &RequestContext,
) -> Served<BTreeMap<String, Vec<ListedIndexAnswer>>> {
    client
        .list_indexes(context, None)
        .await
        .map(ListedIndexAnswer::grouped)
        .map_err(|error| listing_failure(error, context))
}

/// Deletes the index `name` of `collection`. Both names are checked before
/// `context` is built.
pub async fn delete_index<E, C>(
    client: &dyn Client,
    collection: &str,
    name: &str,
    context: C,
) -> Result<(), E>
where
    E: From<ErrorAnswer>,
    C: ContextCallback<E>,
{
    validate_collection_name(collection).map_err(answer)?;
    validate_index_name(name).map_err(answer)?;
    let context = context()?;
    client
        .delete_index(&context, collection, name)
        .await
        .map_err(|error| answer(error).into())
}

/// Adds an equality index on `field_name`, which a request must name.
pub async fn add_encrypted_index(
    client: &dyn Client,
    context: &RequestContext,
    collection: &str,
    field_name: Option<String>,
) -> Served<EncryptedIndexAnswer> {
    validate_collection_name(collection).map_err(answer)?;
    let field_name = field_name
        .ok_or_else(|| answer(crate::client::wire::WireError::FieldNameRequired.into()))?;
    client
        .add_encrypted_index(context, collection, &field_name)
        .await
        .map_err(answer)?;
    Ok(EncryptedIndexAnswer::equality(collection, field_name))
}

pub async fn encrypted_indexes(
    client: &dyn Client,
    context: &RequestContext,
    collection: &str,
) -> Served<Vec<EncryptedIndexAnswer>> {
    validate_collection_name(collection).map_err(answer)?;
    let fields = client
        .encrypted_indexes(context, collection)
        .await
        .map_err(answer)?;
    Ok(fields
        .into_iter()
        .map(|field| EncryptedIndexAnswer::equality(collection, field))
        .collect())
}

/// Every collection's encrypted indexes by collection name. Whatever fails is
/// the node's own fault.
pub async fn all_encrypted_indexes(
    client: &dyn Client,
    context: &RequestContext,
) -> Served<BTreeMap<String, Vec<EncryptedIndexAnswer>>> {
    client
        .all_encrypted_indexes(context)
        .await
        .map(EncryptedIndexAnswer::grouped)
        .map_err(|error| error.internal_answer())
}

pub async fn delete_encrypted_index(
    client: &dyn Client,
    context: &RequestContext,
    collection: &str,
    field: &str,
) -> Served<()> {
    validate_collection_name(collection).map_err(answer)?;
    client
        .delete_encrypted_index(context, collection, field)
        .await
        .map_err(answer)
}
