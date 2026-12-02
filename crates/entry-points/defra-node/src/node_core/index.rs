//! Secondary indexes as the caller `context` names.

use std::sync::Arc;

use db::IndexManager;
use defra_core::{ActionExecution, RequestContext};
use schema::{
    FullTextIndexDescription, IndexDescription, IndexedFieldDescription, VectorIndexDescription,
};
use serde::Serialize;

use super::NodeCore;
use crate::ops::transaction_error;
use crate::{Error, Result};

/// An index and the state of the action that builds it, as Go's
/// `Collection.GetIndexes` returns them.
#[derive(Debug, Clone, Serialize)]
pub struct IndexListing {
    #[serde(rename = "Description")]
    pub description: IndexDescription,
    #[serde(rename = "CollectionName")]
    pub collection_name: String,
    #[serde(rename = "Execution")]
    pub execution: ActionExecution,
}

impl NodeCore<'_> {
    /// Create an index named `name` (generated when `None`) over `fields`
    /// of collection `collection`, `unique` or not, and index the documents
    /// it already holds: a vector index when `vector` describes one, an
    /// full-text index when `fulltext` describes one, and an ordered index otherwise.
    /// Go's `Collection.CreateIndex`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<IndexedFieldDescription>,
        unique: bool,
        vector: Option<VectorIndexDescription>,
        fulltext: Option<FullTextIndexDescription>,
    ) -> Result<IndexDescription> {
        self.new_index(
            context, collection, name, fields, unique, vector, fulltext, true,
        )
        .await
    }

    /// [`Self::create_index`], returning once the index is defined: it is
    /// listed as building until its backfill completes. Go's
    /// `Collection.NewIndex`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<IndexedFieldDescription>,
        unique: bool,
        vector: Option<VectorIndexDescription>,
        fulltext: Option<FullTextIndexDescription>,
    ) -> Result<IndexDescription> {
        self.new_index(
            context, collection, name, fields, unique, vector, fulltext, false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn new_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<IndexedFieldDescription>,
        unique: bool,
        vector: Option<VectorIndexDescription>,
        fulltext: Option<FullTextIndexDescription>,
        wait_for_build: bool,
    ) -> Result<IndexDescription> {
        let caller = self.node.admitted_caller(context)?;
        if caller.txn().is_some() {
            let kind = IndexManager::requested_kind(&fields, unique, vector, fulltext)
                .map_err(db::Error::from)?;
            return self
                .node
                .runner()
                .create_index_in_txn_as(&caller, collection, name, fields, kind)
                .await
                .map_err(transaction_error);
        }
        let database = Arc::clone(self.node.database());
        let context = caller;
        let (collection, name) = (collection.to_owned(), name.map(str::to_owned));
        self.node
            .on_pool(move || async move {
                Ok(database
                    .create_index_as(
                        &context,
                        &collection,
                        name.as_deref(),
                        fields,
                        unique,
                        vector,
                        fulltext,
                        wait_for_build,
                    )
                    .await?)
            })
            .await
    }

    /// The indexes of collection `collection` with their build state, less
    /// the index the node adds for each primary relation on its own. Go's
    /// `Collection.GetIndexes`.
    pub(crate) async fn list_indexes(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<IndexListing>> {
        let caller = self.node.admitted_caller(context)?;
        if caller.txn().is_some() {
            let (version, actions) = self
                .node
                .runner()
                .indexes_in_txn_as(&caller, collection)
                .await
                .map_err(transaction_error)?;
            let indexes = db::index_listing(&version, &actions);
            return Ok(listings(version.name, indexes).collect());
        }
        let database = Arc::clone(self.node.database());
        let context = caller;
        let name = collection.to_owned();
        self.node
            .on_pool(move || async move {
                let collections = database
                    .list_indexes_as(&context, Some(&name))
                    .await
                    .map_err(|error| match error {
                        db::Error::CollectionNotFound(name) => Error::CollectionMissing(name),
                        other => other.into(),
                    })?;
                Ok(collections
                    .into_iter()
                    .flat_map(|collection| listings(collection.collection_name, collection.indexes))
                    .collect())
            })
            .await
    }

    /// The actions running or ended with an error. Go's `ListActions`.
    pub(crate) async fn list_actions(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<ActionExecution>> {
        let database = Arc::clone(self.node.database());
        let context = self.node.admitted_caller(context)?;
        self.node
            .on_pool(move || async move { Ok(database.list_actions_as(&context).await?) })
            .await
    }

    /// How many chunks of `collection` still wait for their vectors.
    pub(crate) async fn embedding_status(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<db::chunk::embed::EmbeddingStatus> {
        let database = Arc::clone(self.node.database());
        let context = self.node.admitted_caller(context)?;
        let collection = collection.to_owned();
        self.node
            .on_pool(move || async move {
                Ok(database.embedding_status_as(&context, &collection).await?)
            })
            .await
    }

    /// Delete index `name` of collection `collection`. Go's
    /// `Collection.DropIndex`.
    pub(crate) async fn delete_index(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        let caller = self.node.admitted_caller(context)?;
        if caller.txn().is_some() {
            return self
                .node
                .runner()
                .drop_index_in_txn_as(&caller, collection, name)
                .await
                .map_err(transaction_error);
        }
        let database = Arc::clone(self.node.database());
        let context = caller;
        let (collection, name) = (collection.to_owned(), name.to_owned());
        self.node
            .on_pool(move || async move {
                Ok(database.drop_index_as(&context, &collection, &name).await?)
            })
            .await
    }
}

fn listings(
    collection_name: String,
    indexes: Vec<(IndexDescription, ActionExecution)>,
) -> impl Iterator<Item = IndexListing> {
    indexes
        .into_iter()
        .map(move |(description, execution)| IndexListing {
            description,
            collection_name: collection_name.clone(),
            execution,
        })
}
