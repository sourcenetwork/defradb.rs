//! Caller-facing secondary index operations outside explicit transactions.

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::{ActionExecution, RequestContext};
use schema::{
    FullTextIndexDescription, IndexDescription, IndexedFieldDescription, VectorIndexDescription,
};

use rapidhash::RapidHashMap;
use schema::CollectionVersion;

use super::listing::report_pending;
use super::{index_listing, IndexManager};
use crate::collection::loader::{collection_names_in, load_collection_from_systemstore_query};
use crate::database::action::index_listing_executions;
use crate::txn::DbTxn;
use crate::{Error, Result, DB};

/// A collection's visible indexes and their build states.
pub struct ClientIndexListing {
    pub collection_name: String,
    pub collection_id: String,
    pub indexes: Vec<(IndexDescription, ActionExecution)>,
}

impl DB {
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
        let kind = match IndexManager::requested_kind(&fields, unique, vector, fulltext) {
            Ok(kind) => kind,
            Err(error) => {
                // Keep Go's refusal order when input validation fails before the attempt.
                let target = self.get_collection(collection)?;
                self.check_collection_or_node_permissions_as(
                    context,
                    target.as_ref().map(|col| col.collection_id()),
                    &[NodePermission::CollectionGet, NodePermission::IndexCreate],
                )
                .await?;
                return Err(error);
            }
        };
        if wait_for_build {
            self.create_index_with_context(context, collection, name, fields, kind)
                .await
        } else {
            self.start_index_with_context(context, collection, name, fields, kind)
                .await
        }
    }

    /// List a collection's visible indexes or the indexes of every collection.
    pub async fn list_indexes_as(
        &self,
        context: &RequestContext,
        collection: Option<&str>,
    ) -> Result<Vec<ClientIndexListing>> {
        // One snapshot for authorization, collection resolution, action records,
        // and pending counts, so a rename/delete or build that commits meanwhile
        // is either wholly in the listing or not at all.
        let txn = self.new_txn(true).await?;
        let datastore = txn.datastore()?;
        let systemstore = txn.systemstore()?;
        let collections = if let Some(name) = collection {
            let target = load_collection_from_systemstore_query(&systemstore, name)
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
            self.check_collection_or_node_permissions_in_txn(
                context,
                txn.acpstore()?,
                target.as_ref().map(|col| col.collection_id()),
                &[NodePermission::CollectionGet, NodePermission::IndexList],
            )
            .await?;
            let col = target.ok_or_else(|| Error::CollectionNotFound(name.to_owned()))?;
            vec![col]
        } else {
            self.check_node_access_in_txn(context, txn.acpstore()?, NodePermission::IndexList)
                .await?;
            let mut collections = Vec::new();
            for name in collection_names_in(&txn).await? {
                if let Some(col) = load_collection_from_systemstore_query(&systemstore, &name)
                    .await
                    .map_err(|error| Error::Other(error.to_string()))?
                {
                    collections.push(col);
                }
            }
            collections
        };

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

    /// Every collection's indexes and build states as `txn` sees them, its
    /// own uncommitted index changes included, by collection name. A
    /// collection deleted in `txn` is gone and one created in it is listed.
    pub async fn all_indexes_in(
        &self,
        txn: &DbTxn,
    ) -> Result<Vec<(CollectionVersion, RapidHashMap<u32, ActionExecution>)>> {
        let systemstore = txn.systemstore()?;
        let datastore = txn.datastore()?;
        let mut listings = Vec::new();
        for name in collection_names_in(txn).await? {
            let Some(collection) = load_collection_from_systemstore_query(&systemstore, &name)
                .await
                .map_err(|error| Error::Other(error.to_string()))?
            else {
                continue;
            };
            if self.is_collection_forbidden(collection.collection_id())?
                && !txn.was_collection_created(collection.collection_id())
            {
                continue;
            }
            let mut actions =
                index_listing_executions(&systemstore, collection.collection_id()).await?;
            report_pending(&datastore, collection.schema(), &mut actions).await?;
            listings.push((collection.schema().clone(), actions));
        }
        Ok(listings)
    }

    /// Every active collection's definition, each with every index it declares
    /// and the build state of those that have one, as `txn` sees them: its own
    /// uncommitted changes included, and no caller's permissions applied. A
    /// `validated` read is one validated scan, so a decision made on it (that
    /// a name is free) conflicts with any change to a definition that commits
    /// first; a read that decides nothing is not validated and conflicts with
    /// nothing.
    pub async fn catalog_in(
        &self,
        txn: &DbTxn,
        validated: bool,
    ) -> Result<Vec<(CollectionVersion, RapidHashMap<u32, ActionExecution>)>> {
        use storage::corekv::{IterOptions, Iterator as _};

        let systemstore = txn.systemstore()?;
        let mut iter = systemstore
            .iterator(
                IterOptions::new()
                    .with_validation(validated)
                    .with_prefix(storage::keys::systemstore::CollectionKey::collection_prefix()),
            )
            .await
            .map_err(Error::from)?;
        let pairs = iter.collect_all().await.map_err(Error::Storage)?;
        iter.close().await.map_err(Error::Storage)?;
        drop(iter);

        let mut listings = Vec::new();
        for pair in pairs {
            let mut definition: CollectionVersion =
                serde_json::from_slice(&pair.value).map_err(|error| {
                    Error::collection_schema_json("failed to deserialize collection", error)
                })?;
            if !definition.is_active || definition.is_placeholder {
                continue;
            }
            if self.is_collection_forbidden(&definition.collection_id)?
                && !txn.was_collection_created(&definition.collection_id)
            {
                continue;
            }
            crate::collection::populate_collection_root_id(&systemstore, &mut definition).await?;
            let actions = index_listing_executions(&systemstore, &definition.collection_id).await?;
            listings.push((definition, actions));
        }
        listings.sort_by(|(left, _), (right, _)| left.name.cmp(&right.name));
        Ok(listings)
    }

    /// Remove the named index from the collection.
    pub async fn drop_index_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        self.drop_index_with_context(context, collection, name)
            .await
    }
}
