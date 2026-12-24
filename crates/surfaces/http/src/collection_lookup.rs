//! The database's collection reads, as the [`CollectionLookup`] the event
//! stream resolves an event's collection with.

use std::sync::Arc;

use async_trait::async_trait;

use crate::router::CollectionLookup;

/// [`CollectionLookup`] over one database.
pub struct DbCollections {
    database: Arc<db::DB>,
}

impl DbCollections {
    pub fn new_arc(database: Arc<db::DB>) -> Arc<dyn CollectionLookup> {
        Arc::new(Self { database })
    }
}

#[async_trait]
impl CollectionLookup for DbCollections {
    async fn find_collection_by_name(
        &self,
        name: &str,
    ) -> crate::Result<Option<schema::CollectionVersion>> {
        // The cache answers almost every open without leaving this thread; a
        // name it does not hold is read from the store on the pool, for a
        // caller on the network edge.
        if let Some(collection) = self.database.get_collection(name)? {
            return Ok(Some(collection.schema().clone()));
        }
        let (database, name) = (Arc::clone(&self.database), name.to_owned());
        let pool = self.database.pool();
        workers::run_on(pool, workers::Target::LeastLoaded, move || async move {
            database
                .find_collection_by_name_full(&name)
                .await
                .map(|opt| opt.map(|collection| collection.schema().clone()))
                .map_err(crate::HttpError::from)
        })
        .await
        .map_err(|error| crate::error::pool_failure("collection name read", error))?
    }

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
