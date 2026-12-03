//! The database's collection management, as the HTTP API's
//! [`CollectionManagementOperations`]: the `defradb start` server serves it,
//! and an embedded node's server when its config turns it on.

use std::borrow::Cow;
use std::sync::Arc;

use async_trait::async_trait;
use defra_core::RequestContext;

use crate::router::{CollectionLookup, CollectionManagementOperations};
use storage::corekv::Store;

/// Adapter that implements CollectionManagementOperations using the database.
pub struct CollectionManagementAdapter<S>
where
    S: Store,
{
    database: Arc<db::DB<S>>,
    /// The request this adapter serves, for one bound to it.
    context: Option<RequestContext>,
}

impl<S> CollectionManagementAdapter<S>
where
    S: Store + 'static,
{
    /// Create a new adapter wrapping the given database.
    pub fn new(database: Arc<db::DB<S>>) -> Self {
        Self {
            database,
            context: None,
        }
    }

    fn context(&self) -> Cow<'_, RequestContext> {
        RequestContext::bound_or_ambient(self.context.as_ref())
    }

    /// Create an Arc-wrapped adapter.
    pub fn new_arc(database: Arc<db::DB<S>>) -> Arc<dyn CollectionManagementOperations> {
        Arc::new(Self::new(database))
    }
}

#[async_trait]
impl<S> CollectionLookup for CollectionManagementAdapter<S>
where
    S: Store + 'static,
{
    async fn find_collection_by_id(
        &self,
        collection_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        self.database
            .find_collection_by_id(collection_id)
            .map(|opt| opt.map(|c| c.schema().clone()))
            .map_err(crate::HttpError::from)
    }

    async fn get_collection_by_version_id(
        &self,
        version_id: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        // A version the cache does not hold is read from the store: on the
        // pool, for a caller on the network edge (an event stream).
        let (database, version_id) = (Arc::clone(&self.database), version_id.to_owned());
        let pool = self.database.pool();
        workers::run_on(pool, workers::Target::LeastLoaded, move || async move {
            database
                .get_collection_by_version_id_full(&version_id)
                .await
                .map(|opt| opt.map(|c| c.schema().clone()))
                .map_err(crate::HttpError::from)
        })
        .await
        .map_err(|error| crate::error::pool_failure("collection version read", error))?
    }
}

#[async_trait]
impl<S> CollectionManagementOperations for CollectionManagementAdapter<S>
where
    S: Store + 'static,
{
    fn bind_request(
        &self,
        context: &RequestContext,
    ) -> Option<Arc<dyn CollectionManagementOperations>> {
        Some(Arc::new(Self {
            database: Arc::clone(&self.database),
            context: Some(context.clone()),
        }))
    }

    async fn list_actions(&self) -> crate::Result<Vec<defra_core::ActionExecution>> {
        self.list_actions_message()
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn purge(&self) -> crate::Result<()> {
        self.purge_message()
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn get_collection_by_name(
        &self,
        name: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        self.get_collection_by_name_message(name)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn has_collection(&self, name: &str) -> crate::Result<bool> {
        self.has_collection_message(name)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn delete_collection_versions(&self, version_ids: Vec<String>) -> crate::Result<()> {
        self.delete_collection_versions_message(version_ids)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn delete_collection(&self, name: &str) -> crate::Result<()> {
        self.delete_collection_message(name)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn delete_collections(&self, names: Vec<String>, active_only: bool) -> crate::Result<()> {
        self.delete_collections_message(names, active_only)
            .await
            .map_err(crate::HttpError::Operation)
    }

    async fn prune_history(&self, name: &str) -> crate::Result<usize> {
        let (database, context, name) = (
            Arc::clone(&self.database),
            self.context().into_owned(),
            name.to_owned(),
        );
        workers::run_on(
            self.database.pool(),
            workers::Target::LeastLoaded,
            move || async move { database.prune_history_as(&context, &name).await },
        )
        .await
        .map_err(|error| {
            crate::error::http_error_from_backend_message(error.report("history prune").into())
        })?
        .map_err(|error| crate::error::http_error_from_backend_message(error.to_string()))
    }
}
impl<S> CollectionManagementAdapter<S>
where
    S: Store + 'static,
{
    async fn list_actions_message(&self) -> Result<Vec<defra_core::ActionExecution>, String> {
        self.database
            .list_actions_as(&self.context())
            .await
            .map_err(|error| error.to_string())
    }

    async fn purge_message(&self) -> Result<(), String> {
        let collections = self
            .database
            .list_collections()
            .map_err(|e| format!("{}", e))?;
        for name in &collections {
            self.database
                .delete_collection_as(&self.context(), name)
                .await
                .map_err(|e| format!("{}", e))?;
        }
        Ok(())
    }

    async fn get_collection_by_name_message(
        &self,
        name: &str,
    ) -> Result<Option<schema::CollectionVersion>, String> {
        self.database
            .get_collection(name)
            .map(|opt| opt.map(|c| c.schema().clone()))
            .map_err(|e| format!("{}", e))
    }

    async fn has_collection_message(&self, name: &str) -> Result<bool, String> {
        self.database
            .has_collection(name)
            .map_err(|e| format!("{}", e))
    }

    async fn delete_collection_versions_message(
        &self,
        version_ids: Vec<String>,
    ) -> Result<(), String> {
        self.database
            .delete_collection_versions_batch_as(&self.context(), version_ids)
            .await
            .map_err(|e| format!("{}", e))
    }

    async fn delete_collection_message(&self, name: &str) -> Result<(), String> {
        self.database
            .delete_collection_as(&self.context(), name)
            .await
            .map_err(|e| format!("{}", e))
    }

    async fn delete_collections_message(
        &self,
        names: Vec<String>,
        active_only: bool,
    ) -> Result<(), String> {
        self.database
            .delete_collections_as(&self.context(), names, active_only)
            .await
            .map_err(|e| format!("{}", e))
    }
}
