//! The client API's index operations: in the transaction the context carries
//! when it carries one, else on the database.

use defra_core::RequestContext;
use query::TransactionRegistry;
use schema::{
    FullTextIndexDescription, IndexDescription, IndexedFieldDescription, VectorIndexDescription,
};

use crate::index::{index_listing, ClientIndexListing, IndexManager};
use crate::{DbTransactionRegistry, Error, Result};

/// An index to create.
#[derive(Debug, Clone)]
pub struct CreateIndex<'a> {
    pub collection: &'a str,
    /// `None` generates a name.
    pub name: Option<String>,
    pub fields: Vec<IndexedFieldDescription>,
    pub unique: bool,
    /// A vector index config; both kinds cover one field and cannot be unique.
    pub vector: Option<VectorIndexDescription>,
    /// A full-text index config, named `__fulltext__:field`.
    pub fulltext: Option<FullTextIndexDescription>,
    /// Return once the definition commits and let the backfill finish on its
    /// own. A transaction's index is built once it commits, whatever this says.
    pub build_in_background: bool,
}

pub(super) async fn create(
    registry: &DbTransactionRegistry,
    context: &RequestContext,
    request: CreateIndex<'_>,
) -> Result<IndexDescription> {
    let CreateIndex {
        collection,
        name,
        fields,
        unique,
        vector,
        fulltext,
        build_in_background,
    } = request;
    if context.txn().is_none() {
        return registry
            .db()
            .create_index_as(
                context,
                collection,
                name.as_deref(),
                fields,
                unique,
                vector,
                fulltext,
                !build_in_background,
            )
            .await;
    }
    let kind = match IndexManager::requested_kind(&fields, unique, vector, fulltext) {
        Ok(kind) => kind,
        Err(refusal) => {
            registry
                .check_index_create_in_txn_as(context, collection)
                .await
                .map_err(Error::QueryBoundary)?;
            return Err(refusal);
        }
    };
    registry
        .create_index_in_txn_as(context, collection, name.as_deref(), fields, kind)
        .await
        .map_err(Error::QueryBoundary)
}

fn listing_of(
    version: schema::CollectionVersion,
    actions: &rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
) -> ClientIndexListing {
    ClientIndexListing {
        indexes: index_listing(&version, actions),
        collection_name: version.name,
        collection_id: version.collection_id,
    }
}

pub(super) async fn list(
    registry: &DbTransactionRegistry,
    context: &RequestContext,
    collection: Option<&str>,
) -> Result<Vec<ClientIndexListing>> {
    if context.txn().is_none() {
        return registry.db().list_indexes_as(context, collection).await;
    }
    match collection {
        Some(collection) => {
            let (version, actions) = registry
                .indexes_in_txn_as(context, collection)
                .await
                .map_err(Error::QueryBoundary)?;
            Ok(vec![listing_of(version, &actions)])
        }
        None => Ok(registry
            .all_indexes_in_txn_as(context)
            .await
            .map_err(Error::QueryBoundary)?
            .into_iter()
            .map(|(version, actions)| listing_of(version, &actions))
            .collect()),
    }
}

pub(super) async fn delete(
    registry: &DbTransactionRegistry,
    context: &RequestContext,
    collection: &str,
    name: &str,
) -> Result<()> {
    match context.txn() {
        None => registry.db().drop_index_as(context, collection, name).await,
        Some(_) => registry
            .drop_index_in_txn_as(context, collection, name)
            .await
            .map_err(Error::QueryBoundary),
    }
}
