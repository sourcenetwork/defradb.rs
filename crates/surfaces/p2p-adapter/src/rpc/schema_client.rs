//! The client's operations on collections, indexes, lenses and views: one
//! method per operation, answering the core's types.
#![cfg_attr(
    all(dylint_lib = "defra_code_shape", not(test)),
    expect(
        crate_result,
        reason = "a call to a peer fails as `CallError` says, which its caller matches on; the crate's own `Result` carries the errors of its P2P operations"
    )
)]

use std::collections::BTreeMap;

use db::client::wire::{
    CountAnswer, CreateIndexBody, EncryptedIndexAnswer, ExistsAnswer, IndexAnswer, LensIdAnswer,
    LensesAnswer, ListedIndexAnswer,
};
use defra_core::{ActionExecution, TxnId};
use schema::CollectionVersion;

use super::client::{CallError, RpcClient};
use super::frame::{Operation, Truncation};

/// The selectors of a lookup of collection versions.
#[derive(Clone, Debug, Default)]
pub struct CollectionSelection {
    pub name: Option<String>,
    pub version_id: Option<String>,
    pub collection_id: Option<String>,
    pub get_inactive: Option<bool>,
}

impl RpcClient {
    async fn done(&self, txn: Option<TxnId>, operation: Operation) -> Result<(), CallError> {
        self.call(txn, operation).await.map(drop)
    }

    /// The collections `sdl` defines.
    pub async fn add_collection(
        &self,
        sdl: &str,
        if_missing: bool,
        txn: Option<TxnId>,
    ) -> Result<Vec<CollectionVersion>, CallError> {
        let operation = Operation::AddCollection {
            sdl: sdl.to_owned(),
            if_missing,
        };
        self.json(txn, operation).await
    }

    pub async fn get_collections(
        &self,
        selection: CollectionSelection,
        txn: Option<TxnId>,
    ) -> Result<Vec<CollectionVersion>, CallError> {
        let CollectionSelection {
            name,
            version_id,
            collection_id,
            get_inactive,
        } = selection;
        let operation = Operation::GetCollections {
            name,
            version_id,
            collection_id,
            get_inactive,
        };
        self.json(txn, operation).await
    }

    pub async fn patch_collections(
        &self,
        patch: serde_json::Value,
        migration: Option<lens::LensConfig>,
        txn: Option<TxnId>,
    ) -> Result<(), CallError> {
        self.done(txn, Operation::PatchCollections { patch, migration })
            .await
    }

    pub async fn set_active_collection(
        &self,
        version_id: &str,
        txn: Option<TxnId>,
    ) -> Result<(), CallError> {
        let operation = Operation::SetActiveCollection {
            version_id: version_id.to_owned(),
        };
        self.done(txn, operation).await
    }

    pub async fn truncate_collection(
        &self,
        name: &str,
        filter: Truncation,
    ) -> Result<(), CallError> {
        let operation = Operation::TruncateCollection {
            name: name.to_owned(),
            filter,
        };
        self.done(None, operation).await
    }

    /// How many documents went.
    pub async fn purge_documents(
        &self,
        name: &str,
        doc_ids: Vec<String>,
        txn: Option<TxnId>,
    ) -> Result<usize, CallError> {
        let operation = Operation::PurgeDocuments {
            name: name.to_owned(),
            doc_ids,
        };
        let purged: CountAnswer = self.json(txn, operation).await?;
        Ok(purged.count)
    }

    pub async fn collection_exists(&self, name: &str) -> Result<bool, CallError> {
        let operation = Operation::CollectionExists {
            name: name.to_owned(),
        };
        let found: ExistsAnswer = self.json(None, operation).await?;
        Ok(found.exists)
    }

    pub async fn delete_collection_versions(
        &self,
        version_ids: Vec<String>,
    ) -> Result<(), CallError> {
        self.done(None, Operation::DeleteCollectionVersions { version_ids })
            .await
    }

    pub async fn delete_collections(
        &self,
        names: Vec<String>,
        active_only: bool,
    ) -> Result<(), CallError> {
        self.done(None, Operation::DeleteCollections { names, active_only })
            .await
    }

    /// How many commits went.
    pub async fn prune_history(&self, name: &str, txn: Option<TxnId>) -> Result<usize, CallError> {
        let operation = Operation::PruneHistory {
            name: name.to_owned(),
        };
        let pruned: CountAnswer = self.json(txn, operation).await?;
        Ok(pruned.count)
    }

    pub async fn list_actions(&self) -> Result<Vec<ActionExecution>, CallError> {
        self.json(None, Operation::ListActions).await
    }

    pub async fn create_index(
        &self,
        collection: &str,
        index: CreateIndexBody,
        txn: Option<TxnId>,
    ) -> Result<IndexAnswer, CallError> {
        let operation = Operation::CreateIndex {
            collection: collection.to_owned(),
            index,
        };
        self.json(txn, operation).await
    }

    pub async fn list_indexes(
        &self,
        collection: &str,
        txn: Option<TxnId>,
    ) -> Result<Vec<ListedIndexAnswer>, CallError> {
        let operation = Operation::ListIndexes {
            collection: Some(collection.to_owned()),
        };
        self.json(txn, operation).await
    }

    /// Every collection's indexes, by collection name.
    pub async fn list_all_indexes(
        &self,
        txn: Option<TxnId>,
    ) -> Result<BTreeMap<String, Vec<ListedIndexAnswer>>, CallError> {
        self.json(txn, Operation::ListIndexes { collection: None })
            .await
    }

    pub async fn delete_index(
        &self,
        collection: &str,
        name: &str,
        txn: Option<TxnId>,
    ) -> Result<(), CallError> {
        let operation = Operation::DeleteIndex {
            collection: collection.to_owned(),
            name: name.to_owned(),
        };
        self.done(txn, operation).await
    }

    pub async fn add_encrypted_index(
        &self,
        collection: &str,
        field_name: Option<String>,
        txn: Option<TxnId>,
    ) -> Result<EncryptedIndexAnswer, CallError> {
        let operation = Operation::AddEncryptedIndex {
            collection: collection.to_owned(),
            field_name,
        };
        self.json(txn, operation).await
    }

    pub async fn list_encrypted_indexes(
        &self,
        collection: &str,
        txn: Option<TxnId>,
    ) -> Result<Vec<EncryptedIndexAnswer>, CallError> {
        let operation = Operation::ListEncryptedIndexes {
            collection: collection.to_owned(),
        };
        self.json(txn, operation).await
    }

    pub async fn list_all_encrypted_indexes(
        &self,
        txn: Option<TxnId>,
    ) -> Result<BTreeMap<String, Vec<EncryptedIndexAnswer>>, CallError> {
        self.json(txn, Operation::ListAllEncryptedIndexes).await
    }

    pub async fn delete_encrypted_index(
        &self,
        collection: &str,
        field: &str,
        txn: Option<TxnId>,
    ) -> Result<(), CallError> {
        let operation = Operation::DeleteEncryptedIndex {
            collection: collection.to_owned(),
            field: field.to_owned(),
        };
        self.done(txn, operation).await
    }

    /// The ID of the lens `config`, Go's `LensConfig` as JSON text, stores.
    pub async fn set_migration(
        &self,
        config: &str,
        txn: Option<TxnId>,
    ) -> Result<String, CallError> {
        let operation = Operation::SetMigration {
            config: config.to_owned(),
        };
        let stored: LensIdAnswer = self.json(txn, operation).await?;
        Ok(stored.lens_id)
    }

    pub async fn add_lens(
        &self,
        lens: serde_json::Value,
        txn: Option<TxnId>,
    ) -> Result<String, CallError> {
        let stored: LensIdAnswer = self.json(txn, Operation::AddLens { lens }).await?;
        Ok(stored.lens_id)
    }

    /// Every stored lens, by content ID.
    pub async fn list_lenses(&self, txn: Option<TxnId>) -> Result<serde_json::Value, CallError> {
        let listed: LensesAnswer = self.json(txn, Operation::ListLenses).await?;
        Ok(listed.lenses)
    }

    pub async fn add_view(
        &self,
        query: &str,
        sdl: &str,
        transform: Option<String>,
        txn: Option<TxnId>,
    ) -> Result<Vec<CollectionVersion>, CallError> {
        let operation = Operation::AddView {
            query: query.to_owned(),
            sdl: sdl.to_owned(),
            transform,
        };
        self.json(txn, operation).await
    }

    pub async fn refresh_views(
        &self,
        names: Option<Vec<String>>,
        selection: CollectionSelection,
        txn: Option<TxnId>,
    ) -> Result<(), CallError> {
        let operation = Operation::RefreshViews {
            name: selection.name,
            names,
            version_id: selection.version_id,
            collection_id: selection.collection_id,
            get_inactive: selection.get_inactive,
        };
        self.done(txn, operation).await
    }

    pub async fn gc_downsample_histories(
        &self,
        names: Option<Vec<String>>,
    ) -> Result<(), CallError> {
        self.done(None, Operation::GcDownsampleHistories { names })
            .await
    }
}
