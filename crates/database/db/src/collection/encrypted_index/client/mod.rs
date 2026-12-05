//! Adding, listing and deleting encrypted indexes as the caller `context`
//! names: the one implementation HTTP, the CLI, FFI and the embedded node
//! call. Each runs in the transaction `context` carries, where the registry
//! checks node access, or else checks it here and runs in one of its own.

mod error;

pub use error::EncryptedIndexError;

use defra_core::RequestContext;
use storage::corekv::Store;

use crate::{DbTransactionRegistry, Result};

impl<S> DbTransactionRegistry<S>
where
    S: Store + 'static,
{
    /// Go's `NewEncryptedIndex`: an equality encrypted index on `field` of
    /// `collection`.
    pub async fn add_encrypted_index_as(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let result = if let Some(txn) = context.txn() {
            self.add_encrypted_index_in_txn(context, &txn.to_string(), collection, field)
                .await
        } else {
            self.db()
                .add_encrypted_index_as(context, collection, field)
                .await
        };
        result.map_err(|error| EncryptedIndexError::from(error).into())
    }

    /// Go's `DeleteEncryptedIndex`: drop the encrypted index on `field` of
    /// `collection`.
    pub async fn delete_encrypted_index_as(
        &self,
        context: &RequestContext,
        collection: &str,
        field: &str,
    ) -> Result<()> {
        let result = if let Some(txn) = context.txn() {
            self.delete_encrypted_index_in_txn(context, &txn.to_string(), collection, field)
                .await
        } else {
            self.db()
                .delete_encrypted_index_as(context, collection, field)
                .await
        };
        result.map_err(|error| EncryptedIndexError::from(error).into())
    }

    /// Go's `ListEncryptedIndexes`: the fields of `collection` that carry an
    /// encrypted index.
    pub async fn encrypted_indexes_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> Result<Vec<String>> {
        let result = if let Some(txn) = context.txn() {
            self.encrypted_indexes_in_txn(context, &txn.to_string(), collection)
                .await
        } else {
            self.db().encrypted_indexes_as(context, collection).await
        };
        result.map_err(|error| EncryptedIndexError::from(error).into())
    }

    /// Go's `ListAllEncryptedIndexes`: every collection's encrypted index
    /// fields, by collection name in name order; a collection without one
    /// is left out. Node access is checked for `list-all-encrypted-index`
    /// alone, as Go checks it.
    pub async fn all_encrypted_indexes_as(
        &self,
        context: &RequestContext,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let result = if let Some(txn) = context.txn() {
            self.all_encrypted_indexes_in_txn(context, &txn.to_string())
                .await
        } else {
            self.db().all_encrypted_indexes_as(context).await
        };
        result.map_err(|error| EncryptedIndexError::from(error).into())
    }
}
