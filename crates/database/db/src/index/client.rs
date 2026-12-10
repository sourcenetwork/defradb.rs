//! Caller-facing secondary index operations outside explicit transactions.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::{ActionExecution, RequestContext};
use schema::{
    FullTextIndexDescription, IndexDescription, IndexedFieldDescription, VectorIndexDescription,
};
use storage::corekv::Store;

use super::listing::report_pending;
use super::{index_listing, IndexManager};
use crate::database::action::index_listing_executions;
use crate::{Result, DB};

/// A collection's visible indexes and their build states.
pub struct ClientIndexListing {
    pub collection_name: String,
    pub collection_id: String,
    pub indexes: Vec<(IndexDescription, ActionExecution)>,
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Define the requested index, optionally returning before backfill completes.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_index_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<IndexedFieldDescription>,
        unique: bool,
        vector: Option<VectorIndexDescription>,
        fulltext: Option<FullTextIndexDescription>,
        wait_for_build: bool,
    ) -> Result<IndexDescription> {
        self.check_node_access_as(context, NodePermission::CollectionGet)
            .await?;
        self.check_node_access_as(context, NodePermission::IndexCreate)
            .await?;
        let kind = IndexManager::requested_kind(&fields, unique, vector, fulltext)?;
        if wait_for_build {
            self.create_index(collection, name, fields, kind).await
        } else {
            self.start_index(collection, name, fields, kind).await
        }
    }

    /// List a collection's visible indexes or the indexes of every collection.
    pub async fn list_indexes_as(
        &self,
        context: &RequestContext,
        collection: Option<&str>,
    ) -> Result<Vec<ClientIndexListing>> {
        if collection.is_some() {
            self.check_node_access_as(context, NodePermission::CollectionGet)
                .await?;
        }
        self.check_node_access_as(context, NodePermission::IndexList)
            .await?;

        let collections = if let Some(name) = collection {
            vec![self.require_collection(name)?]
        } else {
            let mut collections = Vec::new();
            for name in self.list_collections()? {
                if let Some(collection) = self.get_collection(&name)? {
                    collections.push(collection);
                }
            }
            collections
        };

        // One snapshot for every collection's action records and pending
        // counts, so a drain or build that commits meanwhile is either wholly
        // in the listing or not at all.
        let txn = self.new_txn(true).await?;
        let datastore = txn.datastore()?;
        let systemstore = txn.systemstore()?;
        let mut listings = Vec::new();
        for collection in collections {
            let mut actions =
                index_listing_executions(&systemstore, collection.collection_id()).await?;
            report_pending(&datastore, collection.schema(), &mut actions).await?;
            listings.push(ClientIndexListing {
                collection_name: collection.name().to_owned(),
                collection_id: collection.collection_id().to_owned(),
                indexes: index_listing(collection.schema(), &actions),
            });
        }
        drop(datastore);
        drop(systemstore);
        txn.discard()?;
        Ok(listings)
    }

    /// Remove the named index from the collection.
    pub async fn drop_index_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        self.check_node_access_as(context, NodePermission::CollectionGet)
            .await?;
        self.check_node_access_as(context, NodePermission::IndexDelete)
            .await?;
        self.drop_index(collection, name).await
    }
}
