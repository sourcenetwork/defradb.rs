//! The database's index operations, as the HTTP API's [`IndexOperations`]: the
//! `defradb start` server and the embedded node's server both serve them.

use std::borrow::Cow;
use std::sync::Arc;

use async_trait::async_trait;
use defra_core::RequestContext;

use crate::router::{IndexFieldInfo, IndexInfo, IndexOperations};
use schema::IndexedFieldDescription;
use storage::corekv::Store;

/// Adapter that implements IndexOperations using the database.
pub struct IndexAdapter<S>
where
    S: Store,
{
    database: Arc<db::DB<S>>,
    /// The request this adapter serves, for one bound to it.
    context: Option<RequestContext>,
}

impl<S> IndexAdapter<S>
where
    S: Store + 'static,
{
    pub fn new(database: Arc<db::DB<S>>) -> Self {
        Self {
            database,
            context: None,
        }
    }

    fn context(&self) -> Cow<'_, RequestContext> {
        RequestContext::bound_or_ambient(self.context.as_ref())
    }

    pub fn new_arc(database: Arc<db::DB<S>>) -> Arc<dyn IndexOperations> {
        Arc::new(Self::new(database))
    }
}

#[async_trait]
impl<S> IndexOperations for IndexAdapter<S>
where
    S: Store + 'static,
{
    fn bind_request(&self, context: &RequestContext) -> Option<Arc<dyn IndexOperations>> {
        Some(Arc::new(Self {
            database: Arc::clone(&self.database),
            context: Some(context.clone()),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_index(
        &self,
        collection: &str,
        fields: Vec<String>,
        name: Option<&str>,
        unique: bool,
        vector: Option<schema::VectorIndexDescription>,
        fulltext: Option<schema::FullTextIndexDescription>,
        build_in_background: bool,
    ) -> crate::Result<IndexInfo> {
        let indexed_fields = fields
            .into_iter()
            .map(|name| IndexedFieldDescription {
                name,
                descending: false,
            })
            .collect();
        let index_desc = self
            .database
            .create_index_as(
                &self.context(),
                collection,
                name,
                indexed_fields,
                unique,
                vector,
                fulltext,
                !build_in_background,
            )
            .await
            .map_err(|error| crate::HttpError::Database(Arc::new(error)))?;
        let collection_id = self
            .database
            .require_collection(collection)
            .map_err(crate::HttpError::from)?
            .collection_id()
            .to_string();

        Ok(index_info(
            index_desc,
            collection.to_owned(),
            collection_id,
            None,
        ))
    }

    async fn list_indexes(&self, collection: Option<&str>) -> crate::Result<Vec<IndexInfo>> {
        let listings = self
            .database
            .list_indexes_as(&self.context(), collection)
            .await
            .map_err(|error| crate::HttpError::Database(Arc::new(error)))?;
        Ok(listings
            .into_iter()
            .flat_map(|listing| {
                listing
                    .indexes
                    .into_iter()
                    .map(move |(description, execution)| {
                        index_info(
                            description,
                            listing.collection_name.clone(),
                            listing.collection_id.clone(),
                            Some(execution),
                        )
                    })
            })
            .collect())
    }

    async fn delete_index(&self, collection: &str, name: &str) -> crate::Result<()> {
        self.database
            .drop_index_as(&self.context(), collection, name)
            .await
            .map_err(|error| crate::HttpError::Database(Arc::new(error)))
    }
}

fn index_info(
    description: schema::IndexDescription,
    collection: String,
    collection_id: String,
    execution: Option<defra_core::ActionExecution>,
) -> IndexInfo {
    IndexInfo {
        kind: description.kind,
        id: description.id,
        name: description.name,
        collection,
        collection_id,
        fields: description
            .fields
            .into_iter()
            .map(|field| IndexFieldInfo {
                name: field.name,
                direction: Some(if field.descending { "DESC" } else { "ASC" }.to_owned()),
            })
            .collect(),
        unique: description.unique,
        execution,
    }
}
