//! Encrypted (searchable-encryption) indexes as Go's `AddEncryptedIndex`,
//! `ListEncryptedIndexes`, `ListAllEncryptedIndexes` and
//! `DeleteEncryptedIndex` keep them: on the
//! collection's definition. Each reads and writes the definition through the
//! transaction it is given, so in an explicit transaction the change is
//! visible to it at once and to others once it commits.

mod client;

pub use client::EncryptedIndexError;

use std::sync::Arc;

use acp::nac::NodePermission;
use defra_core::RequestContext;
use schema::{CollectionVersion, EncryptedIndexDescription};
use storage::corekv::{IterOptions, Key, OnCommit};
use storage::keys::systemstore::{CollectionKey, CollectionNameKey};

use crate::collection::loader::load_collection_from_systemstore_query;
use crate::collection::Collection;
use crate::error::{Error, Result};
use crate::txn::DbTxn;
use crate::DB;

impl DB {
    /// Add an equality encrypted index on `field` of `collection` as
    /// `context`, checking node access in the transaction that writes it.
    pub async fn add_encrypted_index_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let (db, context) = (Arc::clone(self), context.clone());
        let (collection, field) = (collection.to_owned(), field.to_owned());
        self.transact_db(move |txn| {
            let (db, context) = (Arc::clone(&db), context.clone());
            let (collection, field) = (collection.clone(), field.clone());
            Box::pin(async move {
                check_encrypted_index_access_in(
                    &db,
                    &context,
                    txn,
                    &collection,
                    NodePermission::EncryptedIndexAdd,
                )
                .await?;
                db.add_encrypted_index_in(txn, &collection, &field).await
            })
        })
        .await
    }

    /// Add an equality encrypted index on `field` of `collection` in a
    /// transaction of its own. A definition that changes before it commits
    /// runs it again against the new one, under the node's retry policy.
    pub async fn add_encrypted_index(
        self: &Arc<Self>,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let (db, collection, field) = (Arc::clone(self), collection.to_owned(), field.to_owned());
        self.transact_db(move |txn| {
            let (db, collection, field) = (Arc::clone(&db), collection.clone(), field.clone());
            Box::pin(async move { db.add_encrypted_index_in(txn, &collection, &field).await })
        })
        .await
    }

    /// Delete the encrypted index on `field` of `collection` in a
    /// transaction of its own, retried as
    /// [`add_encrypted_index`](Self::add_encrypted_index) is.
    pub async fn delete_encrypted_index(
        self: &Arc<Self>,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let (db, collection, field) = (Arc::clone(self), collection.to_owned(), field.to_owned());
        self.transact_db(move |txn| {
            let (db, collection, field) = (Arc::clone(&db), collection.clone(), field.clone());
            Box::pin(async move { db.delete_encrypted_index_in(txn, &collection, &field).await })
        })
        .await
    }

    /// Delete the encrypted index on `field` of `collection` as `context`,
    /// checking node access in the transaction that writes it.
    pub async fn delete_encrypted_index_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let (db, context) = (Arc::clone(self), context.clone());
        let (collection, field) = (collection.to_owned(), field.to_owned());
        self.transact_db(move |txn| {
            let (db, context) = (Arc::clone(&db), context.clone());
            let (collection, field) = (collection.clone(), field.clone());
            Box::pin(async move {
                check_encrypted_index_access_in(
                    &db,
                    &context,
                    txn,
                    &collection,
                    NodePermission::EncryptedIndexDelete,
                )
                .await?;
                db.delete_encrypted_index_in(txn, &collection, &field).await
            })
        })
        .await
    }

    /// The fields of `collection` that carry an encrypted index, read and
    /// authorized in one snapshot as `context`.
    pub async fn encrypted_indexes_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<String>> {
        let txn = self.new_txn(true).await?;
        let fields = async {
            check_encrypted_index_access_in(
                self,
                context,
                &txn,
                collection,
                NodePermission::EncryptedIndexList,
            )
            .await?;
            self.encrypted_indexes_in(&txn, collection).await
        }
        .await;
        let _ = txn.discard();
        fields
    }

    /// Every collection's encrypted index fields, read and authorized in one
    /// snapshot as `context`.
    pub async fn all_encrypted_indexes_as(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let txn = self.new_txn(true).await?;
        let all = async {
            self.check_node_access_in_txn(
                context,
                txn.acpstore()?,
                NodePermission::EncryptedIndexListAll,
            )
            .await?;
            self.all_encrypted_indexes_in(&txn).await
        }
        .await;
        let _ = txn.discard();
        all
    }
}

async fn check_encrypted_index_access_in(
    db: &DB,
    context: &RequestContext,
    txn: &DbTxn,
    collection: &str,
    permission: NodePermission,
) -> Result<()> {
    let target = txn.get_collection(collection).await?;
    db.check_collection_or_node_permissions_in_txn(
        context,
        txn.acpstore()?,
        target.as_ref().map(|col| col.collection_id()),
        &[NodePermission::CollectionGet, permission],
    )
    .await
}

impl DB {
    /// Add an equality encrypted index on `field` of `collection`, in `txn`.
    pub async fn add_encrypted_index_in(
        &self,
        txn: &DbTxn,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.rewrite_definition_in(txn, collection, |schema| {
            let Some(definition) = schema.fields.iter().find(|f| f.name == field) else {
                return Err(Error::EncryptedIndexFieldMissing(field.to_owned()));
            };
            // A function field stores nothing, so an encrypted index over it
            // would answer every filter from an empty value.
            if definition.function.is_some() {
                return Err(Error::Other(format!(
                    "cannot index function field. Name: {field}"
                )));
            }
            if schema
                .encrypted_indexes
                .iter()
                .any(|i| i.field_name == field)
            {
                return Err(Error::EncryptedIndexExists(field.to_owned()));
            }
            schema
                .encrypted_indexes
                .push(EncryptedIndexDescription::new(field));
            Ok(())
        })
        .await
    }

    /// Delete the encrypted index on `field` of `collection`, in `txn`.
    pub async fn delete_encrypted_index_in(
        &self,
        txn: &DbTxn,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.rewrite_definition_in(txn, collection, |schema| {
            if !schema
                .encrypted_indexes
                .iter()
                .any(|i| i.field_name == field)
            {
                return Err(Error::EncryptedIndexMissing(field.to_owned()));
            }
            schema.encrypted_indexes.retain(|i| i.field_name != field);
            Ok(())
        })
        .await
    }

    /// The fields of `collection` that carry an encrypted index, as `txn`
    /// sees the definition.
    pub async fn encrypted_indexes_in(&self, txn: &DbTxn, collection: &str) -> Result<Vec<String>> {
        let found = definition_in(txn, collection).await?;
        if self.is_collection_forbidden(found.collection_id())?
            && !txn.was_collection_created(found.collection_id())
        {
            return Err(Error::CollectionNotFound(collection.to_owned()));
        }
        Ok(found
            .schema()
            .encrypted_indexes
            .iter()
            .map(|index| index.field_name.clone())
            .collect())
    }

    /// Every collection's encrypted index fields as `txn` sees the
    /// definitions, its own uncommitted changes included, by collection name
    /// in name order. A collection without one is left out, as Go's
    /// `ListAllEncryptedIndexes` leaves it out.
    pub async fn all_encrypted_indexes_in(
        &self,
        txn: &DbTxn,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let mut all = Vec::new();
        for name in collection_names_in(txn).await? {
            let found = definition_in(txn, &name).await?;
            if self.is_collection_forbidden(found.collection_id())?
                && !txn.was_collection_created(found.collection_id())
            {
                continue;
            }
            let fields: Vec<String> = found
                .schema()
                .encrypted_indexes
                .iter()
                .map(|index| index.field_name.clone())
                .collect();
            if !fields.is_empty() {
                all.push((name, fields));
            }
        }
        Ok(all)
    }

    /// Change `collection`'s active definition with `change` and stage it on
    /// `txn`. The rest of `txn` reads the new definition, and the shared
    /// cache takes it once `txn` commits.
    async fn rewrite_definition_in<F>(&self, txn: &DbTxn, collection: &str, change: F) -> Result<()>
    where
        F: RewriteDefinitionInCallback,
    {
        let found = definition_in(txn, collection).await?;
        crate::chunk::ensure_admin_changeable(found.schema())?;
        let mut updated = found.schema().clone();
        change(&mut updated)?;
        let data = serde_json::to_vec(&updated).map_err(|error| {
            Error::collection_schema_json(
                format!("failed to serialize schema for collection '{collection}'"),
                error,
            )
        })?;
        let systemstore = txn.systemstore()?;
        systemstore
            .set(&CollectionKey::new(&updated.version_id).bytes(), &data)
            .await?;
        systemstore
            .set(
                &CollectionNameKey::new(collection).bytes(),
                updated.version_id.as_bytes(),
            )
            .await?;
        let cached = Collection::load_index_actions(updated, &systemstore).await?;
        txn.uncache_collection(collection);
        let cache = Arc::clone(&self.collections);
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            cache.publish(cached, &[]);
        })))?;
        Ok(())
    }
}

/// The names of the collections `txn` stores an active definition for.
async fn collection_names_in(txn: &DbTxn) -> Result<Vec<String>> {
    let prefix = CollectionNameKey::name_prefix();
    let systemstore = txn.systemstore()?;
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(prefix.clone()))
        .await
        .map_err(Error::from)?;
    let mut names = Vec::new();
    while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
        let name = pair
            .key
            .strip_prefix(prefix.as_slice())
            .unwrap_or(pair.key.as_slice());
        names.push(
            String::from_utf8(name.to_vec()).map_err(|error| {
                Error::text_decode("collection key contains invalid UTF-8", error)
            })?,
        );
    }
    iter.close().await.map_err(Error::Storage)?;
    Ok(names)
}

/// `collection`'s active definition as `txn` stores it.
async fn definition_in(txn: &DbTxn, collection: &str) -> Result<Collection> {
    load_collection_from_systemstore_query(&txn.systemstore()?, collection)
        .await?
        .ok_or_else(|| Error::CollectionNotFound(collection.to_owned()))
}

trait RewriteDefinitionInCallback: FnOnce(&mut CollectionVersion) -> Result<()> {}

impl<CallbackImplementation> RewriteDefinitionInCallback for CallbackImplementation where
    CallbackImplementation: FnOnce(&mut CollectionVersion) -> Result<()> + ?Sized
{
}
