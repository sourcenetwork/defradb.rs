//! Index definitions read and changed inside a transaction. Each operation
//! checks node access in the transaction, `get-collection` first as Go's
//! collection lookup does, and a change that fails leaves nothing behind.

use super::*;
use acp::nac::NodePermission;

impl DbTransactionRegistry {
    /// Go's `Collection.CreateIndex` in transaction `txn_id`: the definition
    /// is visible in the transaction at once and to others once it commits,
    /// and the backfill starts only then.
    pub async fn create_index_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        name: Option<&str>,
        fields: Vec<schema::IndexedFieldDescription>,
        kind: schema::IndexKind,
    ) -> Result<schema::IndexDescription> {
        let db = self.db.clone();
        let acting = context.clone();
        let (collection, name) = (collection.to_owned(), name.map(str::to_owned));
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(&db, &acting, txn, &collection, NodePermission::IndexCreate)
                    .await?;
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let created = db
                    .create_index_in(txn, &collection, name.as_deref(), fields, kind)
                    .await;
                finish_statement(owned, created)
            })
        })
        .await
    }

    /// Go's `Collection.DropIndex` in transaction `txn_id`: the index leaves
    /// the definition the transaction sees, and its entries go once it
    /// commits.
    pub async fn drop_index_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        let db = self.db.clone();
        let acting = context.clone();
        let (collection, name) = (collection.to_owned(), name.to_owned());
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(&db, &acting, txn, &collection, NodePermission::IndexDelete)
                    .await?;
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let dropped = db.drop_index_in(txn, &collection, &name).await;
                finish_statement(owned, dropped)
            })
        })
        .await
    }

    /// [`Self::drop_index_in_txn`] for an index whose build failed, as the
    /// node's own repair of what a statement left: no permission is checked,
    /// and an index that did not fail is not dropped.
    pub async fn drop_failed_index_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        name: &str,
    ) -> Result<()> {
        let db = self.db.clone();
        let (collection, name) = (collection.to_owned(), name.to_owned());
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                let found = txn
                    .get_collection(&collection)
                    .await?
                    .ok_or_else(|| Error::CollectionNotFound(collection.clone()))?;
                let not_found = || Error::IndexNotFound {
                    collection: collection.clone(),
                    index: name.clone(),
                };
                let index = found
                    .schema()
                    .indexes
                    .iter()
                    .find(|index| index.name == name)
                    .ok_or_else(not_found)?;
                let actions = crate::database::action::index_listing_executions(
                    &txn.systemstore()?,
                    found.collection_id(),
                )
                .await?;
                if actions.get(&index.id).map(|action| action.status)
                    != Some(defra_core::ActionStatus::ERRORED)
                {
                    return Err(not_found());
                }
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let dropped = db.drop_index_in(txn, &collection, &name).await;
                finish_statement(owned, dropped)
            })
        })
        .await
    }

    /// Collection `collection` and its index actions by index ID, as
    /// transaction `txn_id` sees them, its own uncommitted changes included.
    pub async fn indexes_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
    ) -> Result<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )> {
        let db = self.db.clone();
        let acting = context.clone();
        let collection = collection.to_owned();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(&db, &acting, txn, &collection, NodePermission::IndexList).await?;
                let found = txn
                    .get_collection(&collection)
                    .await?
                    .ok_or_else(|| Error::CollectionNotFound(collection.clone()))?;
                let mut actions = crate::database::action::index_listing_executions(
                    &txn.systemstore()?,
                    found.collection_id(),
                )
                .await?;
                crate::index::report_pending(&txn.datastore()?, found.schema(), &mut actions)
                    .await?;
                Ok((found.schema().clone(), actions))
            })
        })
        .await
    }

    /// Every collection's indexes and build states by index ID, as
    /// transaction `txn_id` sees them, its own uncommitted changes included.
    /// Node access is checked there, for `list-index` alone, as Go's
    /// unscoped `ListIndexes` checks it.
    pub async fn all_indexes_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
    ) -> Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        let db = self.db.clone();
        let acting = context.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                db.check_node_access_in_txn(&acting, txn.acpstore()?, NodePermission::IndexList)
                    .await?;
                db.all_indexes_in(txn).await
            })
        })
        .await
    }

    /// [`DB::catalog_in`] for transaction `txn_id`: the definitions of every
    /// active collection, with every index and its build state, and no
    /// caller's permissions applied.
    pub async fn catalog_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        validated: bool,
    ) -> Result<
        Vec<(
            schema::CollectionVersion,
            rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
        )>,
    > {
        let db = self.db.clone();
        self.in_txn(context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                db.catalog_in(txn, validated).await
            })
        })
        .await
    }

    /// Go's `AddEncryptedIndex` in transaction `txn_id`.
    pub async fn add_encrypted_index_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.add_encrypted_index_in_txn_for(context, context, txn_id, collection, field)
            .await
    }

    /// [`Self::add_encrypted_index_in_txn`] where `owner` admits the turn and
    /// `context` is the caller whose node access is checked.
    pub async fn add_encrypted_index_in_txn_for(
        &self,
        owner: &RequestContext,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let db = self.db.clone();
        let acting = context.clone();
        let (collection, field) = (collection.to_owned(), field.to_owned());
        self.in_txn_for(owner, context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(
                    &db,
                    &acting,
                    txn,
                    &collection,
                    NodePermission::EncryptedIndexAdd,
                )
                .await?;
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let added = db.add_encrypted_index_in(txn, &collection, &field).await;
                finish_statement(owned, added)
            })
        })
        .await
    }

    /// Go's `DeleteEncryptedIndex` in transaction `txn_id`.
    pub async fn delete_encrypted_index_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        self.delete_encrypted_index_in_txn_for(context, context, txn_id, collection, field)
            .await
    }

    /// [`Self::delete_encrypted_index_in_txn`] where `owner` admits the turn
    /// and `context` is the caller whose node access is checked.
    pub async fn delete_encrypted_index_in_txn_for(
        &self,
        owner: &RequestContext,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let db = self.db.clone();
        let acting = context.clone();
        let (collection, field) = (collection.to_owned(), field.to_owned());
        self.in_txn_for(owner, context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(
                    &db,
                    &acting,
                    txn,
                    &collection,
                    NodePermission::EncryptedIndexDelete,
                )
                .await?;
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let deleted = db.delete_encrypted_index_in(txn, &collection, &field).await;
                finish_statement(owned, deleted)
            })
        })
        .await
    }

    /// Go's `ListEncryptedIndexes` in transaction `txn_id`: the fields with
    /// an encrypted index, its own uncommitted changes included.
    pub async fn encrypted_indexes_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
    ) -> Result<Vec<String>> {
        self.encrypted_indexes_in_txn_for(context, context, txn_id, collection)
            .await
    }

    /// [`Self::encrypted_indexes_in_txn`] where `owner` admits the turn and
    /// `context` is the caller whose node access is checked.
    pub async fn encrypted_indexes_in_txn_for(
        &self,
        owner: &RequestContext,
        context: &RequestContext,
        txn_id: &str,
        collection: &str,
    ) -> Result<Vec<String>> {
        let db = self.db.clone();
        let acting = context.clone();
        let collection = collection.to_owned();
        self.in_txn_for(owner, context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                check_access_in(
                    &db,
                    &acting,
                    txn,
                    &collection,
                    NodePermission::EncryptedIndexList,
                )
                .await?;
                db.encrypted_indexes_in(txn, &collection).await
            })
        })
        .await
    }

    /// Go's `ListAllEncryptedIndexes` in transaction `txn_id`: every
    /// collection's encrypted index fields, by collection name, its own
    /// uncommitted changes included. Node access is checked there, for
    /// `list-all-encrypted-index` alone, as Go checks it.
    pub async fn all_encrypted_indexes_in_txn(
        &self,
        context: &RequestContext,
        txn_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>> {
        self.all_encrypted_indexes_in_txn_for(context, context, txn_id)
            .await
    }

    /// [`Self::all_encrypted_indexes_in_txn`] where `owner` admits the turn
    /// and `context` is the caller whose node access is checked.
    pub async fn all_encrypted_indexes_in_txn_for(
        &self,
        owner: &RequestContext,
        context: &RequestContext,
        txn_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let db = self.db.clone();
        let acting = context.clone();
        self.in_txn_for(owner, context, txn_id, move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                db.check_node_access_in_txn(
                    &acting,
                    txn.acpstore()?,
                    NodePermission::EncryptedIndexListAll,
                )
                .await?;
                db.all_encrypted_indexes_in(txn).await
            })
        })
        .await
    }
}

/// Node access for an operation on a collection, read in `txn`:
/// `get-collection`, as Go's collection lookup checks first, then
/// `permission`, decided in one call. A revocation that commits first aborts
/// the decision.
pub(super) async fn check_access_in(
    db: &DB,
    context: &RequestContext,
    txn: &crate::txn::DbTxn,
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
