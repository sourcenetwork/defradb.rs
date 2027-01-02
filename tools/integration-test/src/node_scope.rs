//! The scope an in-process node call acts in: the caller, the key it signs
//! with and the explicit transaction it runs in, as a scenario action names
//! them.

use defra_core::signing::SigningConfig;
use defra_core::TxnId;
use defra_node::{Node, ScopedNode, TxnNode};

/// Who an in-process node call acts as, the key it signs with, the
/// transaction it runs in, and the client origin tag it carries.
#[derive(Clone)]
pub struct NodeScope {
    pub did: Option<::identity::Did>,
    pub bearer: Option<String>,
    pub signing: Option<SigningConfig>,
    pub txn: Option<TxnId>,
    pub origin: Option<String>,
    /// The collection version the call works through, possibly inactive.
    pub collection_version: Option<String>,
}

impl NodeScope {
    /// `node` acting as the scope's caller, outside any transaction: for the
    /// operations that run in none.
    pub fn scoped<'n>(&self, node: &'n Node) -> ScopedNode<'n> {
        let scoped = match &self.did {
            Some(did) => node.with_identity(did.clone()),
            None => node.anonymous(),
        };
        scoped
            .with_bearer(self.bearer.clone())
            .with_signing(self.signing.clone())
            .with_origin(self.origin.clone())
            .with_collection_version(self.collection_version.clone())
    }

    /// This scope carrying the client origin tag `origin`.
    #[must_use]
    pub fn with_origin(self, origin: Option<String>) -> Self {
        Self { origin, ..self }
    }

    /// `node` acting as the scope's caller, in its transaction when it names
    /// one.
    pub fn on<'n>(&self, node: &'n Node) -> Scoped<'n> {
        let scoped = self.scoped(node);
        match self.txn {
            Some(id) => Scoped::Txn(scoped.with_transaction(id)),
            None => Scoped::Node(scoped),
        }
    }
}

/// A node scoped to an action's caller, in the action's transaction or in
/// none.
pub enum Scoped<'n> {
    Node(ScopedNode<'n>),
    Txn(TxnNode<'n>),
}

/// Forward each listed operation to whichever scope this is.
macro_rules! dispatch {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => {$(
        pub async fn $name(&self, $($arg: $ty),*) -> crate::Result<$ret> {
            let result = match self {
                Self::Node(scoped) => scoped.$name($($arg),*).await,
                Self::Txn(scoped) => scoped.$name($($arg),*).await,
            };
            result.map_err(crate::Error::Node)
        }
    )*};
}

impl Scoped<'_> {
    pub async fn execute_request(&self, request: query::QueryRequest) -> query::QueryResponse {
        match self {
            Self::Node(scoped) => scoped.execute_request(request).await,
            Self::Txn(scoped) => scoped.execute_request(request).await,
        }
    }

    dispatch! {
        fn add_dac_actor_relationship(
            collection: &str,
            doc_id: &str,
            relation: &str,
            target: &str,
        ) -> bool;
        fn delete_dac_actor_relationship(
            collection: &str,
            doc_id: &str,
            relation: &str,
            target: &str,
        ) -> bool;
        fn add_nac_collection_relationship(
            collection: &str,
            relation: &str,
            target_actor: &str,
        ) -> bool;
        fn delete_nac_collection_relationship(
            collection: &str,
            relation: &str,
            target_actor: &str,
        ) -> bool;
        fn add_collection(sdl: &str) -> Vec<schema::CollectionVersion>;
        fn add_collection_if_missing(sdl: &str) -> Vec<schema::CollectionVersion>;
        fn join_collections(
            sdl: &str,
            expected_owner: &identity::Did,
            if_exists: schema::IfExists,
        ) -> Vec<schema::CollectionVersion>;
        fn add_view(
            source_query: &str,
            target_sdl: &str,
            transform: Option<&str>,
        ) -> Vec<schema::CollectionVersion>;
        fn refresh_views(selector: schema::CollectionSelector) -> ();
        fn patch_collection(patch: &str, migration: Option<&serde_json::Value>) -> ();
        fn set_active_collection_version(version_id: &str) -> ();
        fn truncate_collection(name: &str, filter: Option<&query::documents::Filter>) -> ();
        fn set_migration(config: &serde_json::Value) -> String;
        fn add_lens(lens: &serde_json::Value) -> String;
        fn list_lenses() -> serde_json::Map<String, serde_json::Value>;
        fn get_collections(selector: &schema::CollectionSelector) -> Vec<schema::CollectionVersion>;
        fn add_docs(
            collection: &str,
            docs: &[serde_json::Value],
            options: &query::documents::AddOptions,
        ) -> Vec<String>;
        fn update_doc(collection: &str, doc_id: &str, patch: &serde_json::Value) -> ();
        fn save_doc(
            collection: &str,
            doc_id: Option<&str>,
            doc: &serde_json::Value,
            options: &query::documents::AddOptions,
        ) -> String;
        fn save_docs(
            collection: &str,
            docs: &[serde_json::Value],
            options: &query::documents::AddOptions,
        ) -> Vec<String>;
        fn delete_doc(collection: &str, doc_id: &str) -> ();
        fn update_with_filter(
            collection: &str,
            filter: &query::documents::Filter,
            updater: &str,
        ) -> query::documents::DocumentsResult;
        fn delete_with_filter(
            collection: &str,
            filter: &query::documents::Filter,
        ) -> query::documents::DocumentsResult;
        fn create_index(
            collection: &str,
            name: Option<&str>,
            fields: Vec<schema::IndexedFieldDescription>,
            unique: bool,
            vector: Option<schema::VectorIndexDescription>,
            fulltext: Option<schema::FullTextIndexDescription>,
        ) -> schema::IndexDescription;
        fn start_index(
            collection: &str,
            name: Option<&str>,
            fields: Vec<schema::IndexedFieldDescription>,
            unique: bool,
            vector: Option<schema::VectorIndexDescription>,
            fulltext: Option<schema::FullTextIndexDescription>,
        ) -> schema::IndexDescription;
        fn list_indexes(collection: &str) -> Vec<defra_node::IndexListing>;
        fn delete_index(collection: &str, name: &str) -> ();
        fn add_encrypted_index(
            collection: &str,
            field_name: &str,
        ) -> defra_node::EncryptedIndexListing;
        fn list_encrypted_indexes(collection: &str) -> Vec<defra_node::EncryptedIndexListing>;
        fn list_all_encrypted_indexes() -> Vec<(String, Vec<defra_node::EncryptedIndexListing>)>;
        fn delete_encrypted_index(collection: &str, field_name: &str) -> ();
        fn verify_block_signature(cid: &str, public_key: &str, key_type: crypto::KeyType) -> ();
    }
}
