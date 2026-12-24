//! DB-backed serve-gate adapters for CAR serving.

use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_core::{is_lens_block, Block as DefraBlock, Signature};
use p2p::access::{BlockAcpMeta, BlockClass, BlockClassifier, BlockReadGate};
use storage::corekv::Store;

pub struct DbBlockClassifier<S>
where
    S: Store + 'static,
{
    db: Arc<db::DB<S>>,
}

impl<S> DbBlockClassifier<S>
where
    S: Store + 'static,
{
    pub fn new(db: Arc<db::DB<S>>) -> Self {
        Self { db }
    }

    pub fn new_arc(db: Arc<db::DB<S>>) -> Arc<dyn BlockClassifier> {
        Arc::new(Self::new(db))
    }

    async fn attributed_meta(
        &self,
        collection: &schema::CollectionVersion,
        cid: &Cid,
        block: &DefraBlock,
    ) -> Option<BlockAcpMeta> {
        let txn = self.db.new_txn(true).await.ok()?;
        let meta = async {
            let systemstore = txn.systemstore().ok()?;
            let doc_ids = db::docid::map::resolve_block_doc_ids(&systemstore, cid, block)
                .await
                .ok()
                .flatten()?;
            self.attribute(&txn, collection, doc_ids).await
        }
        .await;
        let _ = txn.discard();
        meta
    }

    /// Resolve the block's metadata from the durable doc index alone: the
    /// block→doc map, then the doc's registered collection. This is the same
    /// index the payload path consults for doc IDs, so a merged block yields
    /// the identical meta without reading or hashing its payload. A block
    /// whose owners do not all belong to one collection cannot be attributed
    /// to a single policy, so it stays unattributed; `None` in every
    /// unattributable case, which callers fail closed on.
    async fn indexed_meta(&self, cid: &Cid) -> Option<BlockAcpMeta> {
        let txn = self.db.new_txn(true).await.ok()?;
        let meta = self.indexed_meta_in(&txn, cid).await;
        let _ = txn.discard();
        meta
    }

    async fn indexed_meta_in(&self, txn: &db::DbTxn<S>, cid: &Cid) -> Option<BlockAcpMeta> {
        let attribution = match txn.systemstore() {
            Ok(systemstore) => self.indexed_attribution(&systemstore, cid).await,
            Err(_) => None,
        };
        let (doc_ids, collection_short_id) = attribution?;
        for name in self.db.list_collections().ok()? {
            let Ok(Some(collection)) = self.db.get_collection(&name) else {
                continue;
            };
            if collection.resolved_root_id() != collection_short_id {
                continue;
            }
            return self.attribute(txn, collection.schema(), doc_ids).await;
        }
        None
    }

    /// A chunk's blocks are checked as its parent's, so a missing parent denies.
    async fn attribute(
        &self,
        txn: &db::DbTxn<S>,
        collection: &schema::CollectionVersion,
        doc_ids: Vec<String>,
    ) -> Option<BlockAcpMeta> {
        let meta = |collection: &schema::CollectionVersion, doc_ids| BlockAcpMeta {
            collection_id: collection.collection_id.clone(),
            is_branchable: collection.is_branchable,
            policy: self
                .db
                .effective_policy_for_version(collection)
                .ok()
                .flatten()
                .as_ref()
                .map(|p| (p.id.clone(), p.resource_name.clone())),
            doc_ids,
        };
        if collection.chunk_of.is_none() {
            return Some(meta(collection, doc_ids));
        }
        let parents =
            match db::chunk::access::history_parents(&self.db, txn, collection, &doc_ids).await {
                Ok(parents) if !parents.is_empty() => parents,
                Ok(_) => {
                    tracing::debug!(chunks = %collection.name, "chunk block has no parent here");
                    return None;
                }
                Err(error) => {
                    tracing::warn!(chunks = %collection.name, %error, "chunk parent lookup failed");
                    return None;
                }
            };
        let parent = match db::chunk::access::parent_collection(&self.db, collection) {
            Ok(Some(parent)) => parent,
            Ok(None) => {
                tracing::debug!(chunks = %collection.name, "chunk parent collection not found");
                return None;
            }
            Err(error) => {
                tracing::warn!(chunks = %collection.name, %error, "parent collection lookup failed");
                return None;
            }
        };
        Some(meta(parent.schema(), parents))
    }

    /// The block's owning docs and their shared collection. Ownership is only
    /// an attribution when every owning doc resolves to the same collection:
    /// merges record a linked block against the merging document without
    /// checking the linked block's own schema version, so a composite from
    /// one collection can append a foreign doc to another collection's block
    /// map. Disagreement leaves the block unattributable rather than letting
    /// the lexicographically first owner choose the policy.
    async fn indexed_attribution(
        &self,
        systemstore: &db::NamespaceView,
        cid: &Cid,
    ) -> Option<(Vec<String>, u32)> {
        let doc_ids = db::docid::map::get_doc_ids_for_block(systemstore, &cid.to_string())
            .await
            .ok()?;
        let mut collection_short_id: Option<u32> = None;
        for doc_id in &doc_ids {
            let doc_ref = db::docid::map::get_doc_ref(systemstore, doc_id)
                .await
                .ok()??;
            match collection_short_id {
                None => collection_short_id = Some(doc_ref.collection_short_id),
                Some(current) if current == doc_ref.collection_short_id => {}
                Some(_) => return None,
            }
        }
        Some((doc_ids, collection_short_id?))
    }
}

#[async_trait]
impl<S> BlockClassifier for DbBlockClassifier<S>
where
    S: Store + 'static,
{
    async fn classify(&self, cid: &Cid, data: &[u8]) -> BlockClass {
        match defra_core::block::generate_cid_from_bytes(data) {
            Ok(actual) if &actual == cid => {}
            _ => return BlockClass::Deny,
        }

        if Signature::from_dag_cbor(data).is_ok() {
            return BlockClass::Allow;
        }

        match DefraBlock::from_dag_cbor(data) {
            Ok(block) => {
                if block.delta.is_definition() {
                    return BlockClass::Allow;
                }

                let Some(collection_version_id) = block.delta.collection_version_id() else {
                    return BlockClass::Deny;
                };
                let collection = match self
                    .db
                    .get_collection_by_version_id_full(collection_version_id)
                    .await
                {
                    Ok(Some(collection)) => collection,
                    Ok(None) | Err(_) => return BlockClass::Deny,
                };
                match self.attributed_meta(collection.schema(), cid, &block).await {
                    Some(meta) => BlockClass::Data(meta),
                    None => BlockClass::Deny,
                }
            }
            Err(_) if is_lens_block(data) => BlockClass::Allow,
            Err(_) => BlockClass::Deny,
        }
    }

    async fn classify_indexed(&self, cid: &Cid) -> Option<BlockClass> {
        self.indexed_meta(cid).await.map(BlockClass::Data)
    }
}

/// Who a document judged with its policy's relationship log may be sent to:
/// the database's answer (`DB::may_share`).
#[async_trait]
trait Shares: Send + Sync {
    /// Whether the database judges its policies with relationship logs.
    fn logged(&self) -> bool;

    async fn may_share(&self, policy_id: &str, doc_id: &str, peer: Option<&str>) -> bool;

    /// The metadata of document `doc_id` of `collection_id`, a chunk's being
    /// its parent's.
    async fn document_meta(&self, collection_id: &str, doc_id: &str) -> Option<BlockAcpMeta>;
}

/// The database a gate asks, held weakly: the database holds the gate (its
/// send gate), so a strong handle would keep both alive past the node.
struct DbShares<S>
where
    S: Store + 'static,
{
    db: std::sync::Weak<db::DB<S>>,
}

#[async_trait]
impl<S> Shares for DbShares<S>
where
    S: Store + 'static,
{
    fn logged(&self) -> bool {
        self.db
            .upgrade()
            .is_some_and(|db| db.relationships_logged())
    }

    async fn may_share(&self, policy_id: &str, doc_id: &str, peer: Option<&str>) -> bool {
        let Some(db) = self.db.upgrade() else {
            return false;
        };
        match db.may_share(policy_id, doc_id, peer).await {
            Ok(shared) => shared,
            Err(error) => {
                tracing::debug!(policy_id, doc_id, %error, "share undecided: not sent");
                false
            }
        }
    }

    async fn document_meta(&self, collection_id: &str, doc_id: &str) -> Option<BlockAcpMeta> {
        let db = self.db.upgrade()?;
        let collection = db.find_collection_by_id(collection_id).ok()??;
        let governed = collection.schema().chunk_of.is_some()
            || db
                .effective_policy_for_version(collection.schema())
                .ok()
                .flatten()
                .is_some();
        if !governed {
            return None;
        }
        let classifier = DbBlockClassifier::new(db);
        let txn = classifier.db.new_txn(true).await.ok()?;
        let meta = classifier
            .attribute(&txn, collection.schema(), vec![doc_id.to_owned()])
            .await;
        let _ = txn.discard();
        meta
    }
}

pub struct DbBlockReadGate {
    acp: Arc<dyn acp::DocumentACP>,
    shares: Option<Arc<dyn Shares>>,
}

impl DbBlockReadGate {
    /// A gate that asks `acp` whether a peer may read.
    pub fn new(acp: Arc<dyn acp::DocumentACP>) -> Self {
        Self { acp, shares: None }
    }

    pub fn new_arc(acp: Arc<dyn acp::DocumentACP>) -> Arc<dyn BlockReadGate> {
        Arc::new(Self::new(acp))
    }

    /// A gate for `db`: a document `db` judges with its policy's
    /// relationship log is sent only to a peer whose identity holds `share`
    /// on it there (`defra.acp.exchange.share`); anything else is asked of
    /// `acp` as [`Self::new`] does.
    pub fn for_db<S>(acp: Arc<dyn acp::DocumentACP>, db: Arc<db::DB<S>>) -> Arc<dyn BlockReadGate>
    where
        S: Store + 'static,
    {
        Arc::new(Self {
            acp,
            shares: Some(Arc::new(DbShares {
                db: Arc::downgrade(&db),
            })),
        })
    }

    fn shares_for(&self, meta: &BlockAcpMeta) -> Option<&Arc<dyn Shares>> {
        self.shares
            .as_ref()
            .filter(|shares| meta.policy.is_some() && !meta.doc_ids.is_empty() && shares.logged())
    }
}

#[async_trait]
impl BlockReadGate for DbBlockReadGate {
    fn decides_alone(&self, meta: &BlockAcpMeta) -> bool {
        self.shares_for(meta).is_some()
    }

    async fn document_meta(&self, collection_id: &str, doc_id: &str) -> Option<BlockAcpMeta> {
        let meta = self
            .shares
            .as_ref()?
            .document_meta(collection_id, doc_id)
            .await?;
        self.decides_alone(&meta).then_some(meta)
    }

    async fn may_read(&self, identity: &acp::Identity, meta: &BlockAcpMeta) -> bool {
        let Some((policy_id, resource_name)) = meta.policy.as_ref() else {
            return true;
        };
        if let Some(shares) = self.shares_for(meta) {
            let peer = match identity {
                acp::Identity::Authenticated(did) => Some(did.to_string()),
                _ => None,
            };
            for doc_id in &meta.doc_ids {
                if shares.may_share(policy_id, doc_id, peer.as_deref()).await {
                    return true;
                }
            }
            return false;
        }

        let checker = acp::read_access::DirectChecker {
            acp: self.acp.as_ref(),
            identity,
        };

        if meta.doc_ids.is_empty() {
            return acp::read_access::check_doc_read_access(
                &checker,
                policy_id,
                resource_name,
                &meta.collection_id,
                meta.is_branchable,
                "",
            )
            .await
            .unwrap_or(false);
        }

        for doc_id in &meta.doc_ids {
            if acp::read_access::check_doc_read_access(
                &checker,
                policy_id,
                resource_name,
                &meta.collection_id,
                meta.is_branchable,
                doc_id,
            )
            .await
            .unwrap_or(false)
            {
                return true;
            }
        }

        false
    }
}

#[cfg(test)]
#[path = "read_gate_chunk_tests.rs"]
mod chunk_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use acp::{
        DocumentACP, Identity, LocalDocumentACP, MemoryAcpStore, PersistentZanzibarStore,
        ZanzibarDocumentACP,
    };
    use db::{AutoCommitMutator, DB};
    use document::Document;
    use p2p::access::{BlockAcpMeta, BlockClass, BlockClassifier, BlockReadGate};
    use query::DocMutator;
    use schema::CollectionVersion;
    use storage::RegolithStore;

    use super::{DbBlockClassifier, DbBlockReadGate};

    /// `name`'s version as `get_collections_as` reports it.
    async fn collection(db: &db::DB<RegolithStore>, name: &str) -> CollectionVersion {
        db.get_collections_as(
            &defra_core::RequestContext::ambient(),
            &db::CollectionSelector::with_names(vec![name.into()]),
        )
        .await
        .unwrap()
        .remove(0)
    }

    /// A database holding `User`, branchable under `policy1`, and its version.
    async fn user_db() -> (Arc<db::DB<RegolithStore>>, CollectionVersion) {
        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type User @branchable @policy(id: "policy1", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        let user = collection(&db, "User").await;
        (db, user)
    }

    fn data_block(collection_version_id: &str) -> (cid::Cid, Vec<u8>) {
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Lww(defra_core::LwwDeltaPayload {
                field_name: "name".to_string(),
                priority: 1,
                collection_version_id: collection_version_id.to_string(),
                data: b"Alice".to_vec(),
            }),
            vec![],
            vec![],
        );
        let bytes = block.to_dag_cbor().unwrap();
        let cid = defra_core::block::generate_cid_from_bytes(&bytes).unwrap();
        (cid, bytes)
    }

    #[nuclei::test]
    async fn classifier_uses_serving_cid_owner_metadata() {
        let (db, user) = user_db().await;
        let (cid, bytes) = data_block(&user.version_id);

        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            db::docid::map::set_block_doc_id_mapping(
                &systemstore,
                &cid.to_string(),
                "doc-from-index",
            )
            .await
            .unwrap();
        }
        txn.commit().await.unwrap();

        let classifier = DbBlockClassifier::new(db);
        let class = classifier.classify(&cid, &bytes).await;

        match class {
            BlockClass::Data(meta) => {
                assert_eq!(meta.collection_id, user.collection_id);
                assert!(meta.is_branchable);
                assert_eq!(
                    meta.policy,
                    Some(("policy1".to_string(), "users".to_string()))
                );
                assert_eq!(meta.doc_ids, vec!["doc-from-index"]);
            }
            other => panic!("expected data block, got {other:?}"),
        }
    }

    #[nuclei::test]
    async fn classifier_denies_field_block_without_owner_metadata() {
        let (db, user) = user_db().await;
        let (cid, bytes) = data_block(&user.version_id);

        let classifier = DbBlockClassifier::new(db);

        assert_eq!(classifier.classify(&cid, &bytes).await, BlockClass::Deny);
    }

    #[nuclei::test]
    async fn indexed_classification_refuses_cross_collection_co_ownership() {
        let (db, user) = user_db().await;
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Other @policy(id: "policy2", resource: "others") { name: String }"#,
        )
        .await
        .unwrap();
        let (cid, _bytes) = data_block(&user.version_id);
        let first = db
            .get_collection("User")
            .unwrap()
            .expect("created collection")
            .resolved_root_id();
        let second = db
            .get_collection("Other")
            .unwrap()
            .expect("created collection")
            .resolved_root_id();

        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            db::docid::map::set_doc_id_mapping(&systemstore, first, 1, "bae-doc-a")
                .await
                .unwrap();
            db::docid::map::set_doc_id_mapping(&systemstore, second, 2, "bae-doc-b")
                .await
                .unwrap();
            db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), "bae-doc-a")
                .await
                .unwrap();
            db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), "bae-doc-b")
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let classifier = DbBlockClassifier::new(db);

        assert!(
            classifier.classify_indexed(&cid).await.is_none(),
            "an owner in another collection must not choose this block's policy"
        );
    }

    #[nuclei::test]
    async fn indexed_classification_resolves_metadata_without_the_payload() {
        let (db, user) = user_db().await;
        let (cid, _bytes) = data_block(&user.version_id);
        let collection_short_id = db
            .get_collection("User")
            .unwrap()
            .expect("created collection")
            .resolved_root_id();

        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            db::docid::map::set_doc_id_mapping(&systemstore, collection_short_id, 1, "bae-doc-1")
                .await
                .unwrap();
            db::docid::map::set_block_doc_id_mapping(&systemstore, &cid.to_string(), "bae-doc-1")
                .await
                .unwrap();
        }
        txn.commit().await.unwrap();

        let classifier = DbBlockClassifier::new(db);

        match classifier.classify_indexed(&cid).await {
            Some(BlockClass::Data(meta)) => {
                assert_eq!(meta.collection_id, user.collection_id);
                assert!(meta.is_branchable);
                assert_eq!(
                    meta.policy,
                    Some(("policy1".to_string(), "users".to_string()))
                );
                assert_eq!(meta.doc_ids, vec!["bae-doc-1"]);
            }
            other => panic!("expected indexed data metadata, got {other:?}"),
        }

        let absent = defra_core::block::generate_cid_from_bytes(b"absent").unwrap();
        assert!(
            classifier.classify_indexed(&absent).await.is_none(),
            "an unmapped block stays unattributable"
        );
    }

    /// A block written at a collection's first version still names that
    /// version once the schema moved on, and is classified under the
    /// collection's policy, which every version shares: a stranger and an
    /// anonymous peer may not read it.
    #[nuclei::test]
    async fn a_block_retained_at_an_earlier_version_keeps_the_collections_policy() {
        let stranger =
            identity::Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap();
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let context = defra_core::RequestContext::ambient();
        db.add_collection(
            &context,
            r#"type User @policy(id: "users-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        let first = collection(&db, "User").await;
        let collection_arc = db.get_collection("User").unwrap().unwrap();
        let mut document = Document::new(collection_arc.schema_arc());
        document.set("name", "Alice").unwrap();
        let created = AutoCommitMutator::new(db.clone())
            .create("User", document)
            .await
            .unwrap();
        let bytes = created.commit_block.expect("created block bytes");
        let cid = created.commit_cid.expect("created block CID");
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/User/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let active = collection(&db, "User").await;
        assert_ne!(active.version_id, first.version_id, "the schema moved on");

        let acp: Arc<dyn DocumentACP> = Arc::new(ZanzibarDocumentACP::new(Arc::new(
            PersistentZanzibarStore::from_store(store),
        )));
        db.set_document_acp(acp.clone());
        let classifier = DbBlockClassifier::new(db);
        let BlockClass::Data(meta) = classifier.classify(&cid, &bytes).await else {
            panic!("the retained block must be attributed");
        };
        assert_eq!(meta.collection_id, active.collection_id);
        assert_eq!(
            meta.policy,
            Some(("users-policy".to_string(), "users".to_string()))
        );

        let gate = DbBlockReadGate::new(acp);
        assert!(
            !gate
                .may_read(&Identity::Authenticated(stranger), &meta)
                .await,
            "an unrelated identity cannot read a retained block"
        );
        assert!(
            !gate.may_read(&Identity::Anonymous, &meta).await,
            "an anonymous peer cannot read a retained block"
        );
    }

    #[nuclei::test]
    async fn node_identity_without_a_grant_cannot_read_a_protected_block() {
        let owner =
            identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        let node =
            identity::Did::new("did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR").unwrap();
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        acp.register_doc_object(&owner, "policy1", "users", "doc1", &[])
            .await
            .unwrap();
        let gate = DbBlockReadGate::new(acp);
        let meta = BlockAcpMeta {
            collection_id: "collection1".to_string(),
            is_branchable: false,
            policy: Some(("policy1".to_string(), "users".to_string())),
            doc_ids: vec!["doc1".to_string()],
        };

        assert!(
            !gate.may_read(&Identity::Authenticated(node), &meta).await,
            "the process owner must satisfy document ACP when serving blocks"
        );
    }

    const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const STRANGER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

    const ARTICLE_SDL: &str = r#"type Article @policy(id: "policy1", resource: "users") {
        title: String
        body: String @chunk(maxChars: 64)
    }"#;

    async fn article_with_chunks() -> (Arc<db::DB<RegolithStore>>, query::mutator::CreateResult) {
        use query::DocMutator;

        let db = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), ARTICLE_SDL)
            .await
            .unwrap();
        let collection = db.get_collection("Article").unwrap().unwrap();
        let mut doc = document::Document::new(collection.schema_arc());
        doc.set("title", "t").unwrap();
        doc.set(
            "body",
            "First paragraph.\n\nSecond paragraph that is a little longer.",
        )
        .unwrap();
        let created = db::AutoCommitMutator::new(db.clone())
            .create("Article", doc)
            .await
            .unwrap();
        assert!(!created.derived.is_empty());
        (db, created)
    }

    async fn chunk_block(db: &db::DB<RegolithStore>, cid: &cid::Cid) -> Vec<u8> {
        use blockstore::Blockstore as _;

        blockstore::DefraBlockstore::new(db.store().clone(), false)
            .get(cid)
            .await
            .unwrap()
            .unwrap()
            .to_vec()
    }

    #[nuclei::test]
    async fn a_chunk_block_is_served_as_its_parents_to_the_parents_readers_only() {
        let (db, created) = article_with_chunks().await;
        let parent = created.doc_id.to_string();
        let article = db.get_collection("Article").unwrap().unwrap();
        let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
        let owner = identity::Did::new(OWNER).unwrap();
        acp.register_doc_object(&owner, "policy1", "users", &parent, &[])
            .await
            .unwrap();
        let gate = DbBlockReadGate::new(acp);
        let classifier = DbBlockClassifier::new(db.clone());

        for chunk in &created.derived {
            let bytes = chunk_block(&db, &chunk.commit_cid).await;
            for class in [
                classifier.classify(&chunk.commit_cid, &bytes).await,
                classifier
                    .classify_indexed(&chunk.commit_cid)
                    .await
                    .expect("an indexed chunk block"),
            ] {
                let BlockClass::Data(meta) = class else {
                    panic!("expected the parent's metadata, got {class:?}");
                };
                assert_eq!(meta.doc_ids, vec![parent.clone()]);
                assert_eq!(meta.collection_id, article.schema().collection_id);
                assert_eq!(
                    meta.policy,
                    Some(("policy1".to_string(), "users".to_string()))
                );
                assert!(
                    gate.may_read(&Identity::Authenticated(owner.clone()), &meta)
                        .await
                );
                let stranger = Identity::Authenticated(identity::Did::new(STRANGER).unwrap());
                assert!(!gate.may_read(&stranger, &meta).await);
                assert!(!gate.may_read(&Identity::Anonymous, &meta).await);
            }
        }
    }

    #[nuclei::test]
    async fn a_chunk_block_is_denied_until_its_parent_has_merged() {
        let (source, created) = article_with_chunks().await;
        let chunk = &created.derived[0];
        let bytes = chunk_block(&source, &chunk.commit_cid).await;

        let peer = Arc::new(db::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        peer.add_collection(&defra_core::RequestContext::ambient(), ARTICLE_SDL)
            .await
            .unwrap();
        let txn = peer.new_txn(false).await.unwrap();
        db::docid::map::set_block_doc_id_mapping(
            &txn.systemstore().unwrap(),
            &chunk.commit_cid.to_string(),
            &chunk.doc_id.to_string(),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();

        let classifier = DbBlockClassifier::new(peer);
        assert_eq!(
            classifier.classify(&chunk.commit_cid, &bytes).await,
            BlockClass::Deny
        );
    }
}
