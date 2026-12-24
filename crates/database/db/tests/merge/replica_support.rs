//! A remote provider several receivers share, a creator's node that signs
//! its own blocks, and receivers that merge them.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity, ReplicaGrant};
use async_trait::async_trait;
use blockstore::{Blockstore as _, DefraBlockstore};
use bytes::Bytes;
use cid::Cid;
use crypto::{Key as _, PrivateKey as _};
use db::database::{DbOptions, DB};
use db::merge::acp_merge_handler::AcpMergeHandler;
use db::merge::merge_handler::DbMergeHandler;
use db::merge::{ReplicaOwnership, ReplicaRegistration};
use db::AutoCommitMutator;
use defra_core::block::{
    Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, Signature,
    SignatureHeader, SignatureType,
};
use defra_core::merge::{BlockMetadata, MergeBlock, MergeHandler, MergeOutcome};
use defra_core::signing::{set_signing_config, SigningConfig, SigningKeyType};
use document::{DocID, Document, NormalValue};
use identity::{Did, Identity as _};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use regolith::sync::HopscotchMap;
use schema::CollectionVersion;
use storage::RegolithStore;
use zanzibar::types::Subject;

pub(crate) const POLICY: &str = "replica-policy";
pub(crate) const RESOURCE: &str = "users";
pub(crate) const USERS_SDL: &str =
    r#"type Users @policy(id: "replica-policy", resource: "users") { name: String }"#;

type Map<K, V> = HopscotchMap<K, V, rapidhash::fast::RandomState>;
type Blocks = DefraBlockstore;
pub(crate) type Composite = (Cid, Bytes);

fn map<K, V>() -> Map<K, V>
where
    K: std::hash::Hash + Eq + Clone + 'static,
    V: Clone + 'static,
{
    HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
}

/// One Vera deployment, as far as these tests need one: owners, relations,
/// and switches that hold registrations or the adds of a relation, as an
/// unreachable provider would.
pub(crate) struct Chain {
    owners: Map<String, Did>,
    relations: Map<(String, String, String), ()>,
    archived: Map<String, ()>,
    held_relations: Map<String, ()>,
    pub(crate) hold_registrations: AtomicBool,
    /// Whether the deployment is Vera, as vera.rs is: an object it never
    /// registered is told apart from a closed one, and is public only when
    /// the document's signed first block states it has no owner.
    pub(crate) public_absence: AtomicBool,
    pub(crate) reads: AtomicUsize,
}

impl Chain {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            owners: map(),
            relations: map(),
            archived: map(),
            held_relations: map(),
            hold_registrations: AtomicBool::new(false),
            public_absence: AtomicBool::new(false),
            reads: AtomicUsize::new(0),
        })
    }

    pub(crate) fn owner(&self, doc: &str) -> Option<Did> {
        self.owners.get(doc)
    }

    /// The object's owner, unless it is archived.
    fn live_owner(&self, doc: &str) -> Option<Did> {
        self.owner(doc).filter(|_| !self.archived.contains_key(doc))
    }

    /// Archive `doc` as vera.rs does on its owner's delete: the owner record
    /// stays, so nobody registers the object again, but reads show it
    /// unregistered and every access check denies.
    pub(crate) fn archive(&self, doc: &str) {
        assert!(
            self.owners.contains_key(doc),
            "only a registered object is archived"
        );
        self.archived.insert(doc.to_owned(), ());
    }

    pub(crate) fn holds(&self, doc: &str, relation: &str, did: &Did) -> bool {
        self.relations
            .contains_key(&(doc.to_owned(), relation.to_owned(), did.to_string()))
    }

    pub(crate) fn grant(&self, doc: &str, relation: &str, did: &Did) {
        self.relations
            .insert((doc.to_owned(), relation.to_owned(), did.to_string()), ());
    }

    pub(crate) fn revoke(&self, doc: &str, relation: &str, did: &Did) {
        self.relations
            .remove(&(doc.to_owned(), relation.to_owned(), did.to_string()));
    }

    /// Adds of `relation` fail as unreachable until released.
    pub(crate) fn hold(&self, relation: &str) {
        self.held_relations.insert(relation.to_owned(), ());
    }

    pub(crate) fn release(&self, relation: &str) {
        self.held_relations.remove(relation);
    }

    /// The deployment as one node sees it: it signs as `actor`.
    pub(crate) fn as_node(self: &Arc<Self>, actor: &Did) -> Arc<dyn DocumentACP> {
        Arc::new(ChainView {
            chain: Arc::clone(self),
            actor: actor.clone(),
        })
    }
}

struct ChainView {
    chain: Arc<Chain>,
    actor: Did,
}

impl ChainView {
    fn read(&self) {
        self.chain.reads.fetch_add(1, Ordering::SeqCst);
    }

    fn change(
        &self,
        add: bool,
        requestor: &Did,
        target: &Did,
        doc: &str,
        relation: &str,
    ) -> acp::Result<bool> {
        if add && self.chain.held_relations.contains_key(relation) {
            return Err(acp::Error::ProviderUnavailable("held".into()));
        }
        if self.chain.live_owner(doc).as_ref() != Some(requestor) {
            return Err(acp::Error::NotOwner {
                operation: "create actor relationship".into(),
            });
        }
        if add {
            self.chain.grant(doc, relation, target);
        } else {
            self.chain.revoke(doc, relation, target);
        }
        Ok(true)
    }
}

#[async_trait]
impl DocumentACP for ChainView {
    fn unregistered_documents_are_public(&self) -> bool {
        self.chain.public_absence.load(Ordering::SeqCst)
    }

    fn vera_mode(&self) -> bool {
        self.chain.public_absence.load(Ordering::SeqCst)
    }

    fn own_actor(&self) -> Option<Did> {
        Some(self.actor.clone())
    }

    /// As vera.rs answers: an object it holds no live registration for, or
    /// one it archived, waits.
    async fn document_registration(
        &self,
        _: &str,
        _: &str,
        doc: &str,
    ) -> acp::Result<acp::DocumentRegistration> {
        self.read();
        Ok(if self.chain.live_owner(doc).is_some() {
            acp::DocumentRegistration::Live
        } else if self.vera_mode() {
            acp::DocumentRegistration::Awaited
        } else {
            acp::DocumentRegistration::Closed
        })
    }

    async fn register_doc_object(
        &self,
        identity: &Did,
        _: &str,
        _: &str,
        doc: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        if self.chain.hold_registrations.load(Ordering::SeqCst) {
            return Err(acp::Error::ProviderUnavailable("held".into()));
        }
        if self
            .chain
            .owners
            .insert_if_absent(doc.to_owned(), identity.clone())
            .is_some()
        {
            return Err(acp::Error::DocumentAlreadyRegistered(doc.to_owned()));
        }
        Ok(())
    }

    async fn is_doc_registered(&self, _: &str, _: &str, doc: &str) -> acp::Result<bool> {
        self.read();
        Ok(self.chain.live_owner(doc).is_some())
    }

    async fn get_doc_owner(&self, _: &str, _: &str, doc: &str) -> acp::Result<Option<Did>> {
        self.read();
        Ok(self.chain.live_owner(doc))
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: DocumentPermission,
        _: &str,
        _: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        self.read();
        let Identity::Authenticated(did) = identity else {
            return Ok(false);
        };
        if self.chain.archived.contains_key(doc) {
            return Ok(false);
        }
        if self.chain.owner(doc).as_ref() == Some(did) {
            return Ok(true);
        }
        let writes = self.chain.holds(doc, "writer", did);
        Ok(match permission {
            DocumentPermission::Read => writes || self.chain.holds(doc, "reader", did),
            _ => writes,
        })
    }

    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        _: &str,
        _: &str,
        doc: &str,
        relation: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        self.change(true, requestor, target, doc, relation)
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        _: &str,
        _: &str,
        doc: &str,
        relation: &str,
        _: &[String],
    ) -> acp::Result<bool> {
        self.change(false, requestor, target, doc, relation)
    }

    /// As vera.rs: a document delete never archives the object.
    async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> acp::Result<()> {
        Ok(())
    }
}

/// The embedder: which actors are this deployment's own, and what a receiver
/// grants on a document it registers: read for the deployment's nodes, then
/// write for the creator.
pub(crate) struct Embedder {
    pub(crate) own: Vec<Did>,
    pub(crate) nodes: Vec<Did>,
}

impl ReplicaOwnership for Embedder {
    fn is_own_actor(&self, _collection: &str, actor: &Did) -> bool {
        self.own.contains(actor)
    }

    fn creator_grants(&self, _collection: &str, creator: &Did, _doc_id: &str) -> Vec<ReplicaGrant> {
        self.nodes
            .iter()
            .map(|node| ReplicaGrant::new("reader", Subject::Entity(node.clone())))
            .chain([ReplicaGrant::new(
                "writer",
                Subject::Entity(creator.clone()),
            )])
            .collect()
    }
}

/// A key that signs blocks, and its DID.
#[derive(Clone)]
pub(crate) struct Key {
    signing: SigningConfig,
    private: Arc<crypto::Ed25519PrivateKey>,
    pub(crate) did: Did,
}

pub(crate) fn key() -> Key {
    let key = crypto::generate_ed25519().unwrap();
    let public_key = key.public_key();
    Key {
        private: Arc::new(key.clone()),
        did: Did::new(public_key.did().unwrap()).unwrap(),
        signing: SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: key.raw_owned(),
            public_key_bytes: public_key.raw_owned(),
            public_key_hex: hex::encode(public_key.raw()),
            remote_signer: None,
            signing_authorization: None,
        },
    }
}

/// The creator's node, on its own deployment: no ACP, every block signed by
/// the key that writes it.
pub(crate) struct Source {
    db: Arc<DB>,
    pub(crate) blocks: Arc<Blocks>,
    version: CollectionVersion,
}

impl Source {
    pub(crate) async fn open() -> Self {
        Self::with_sdl(USERS_SDL).await
    }

    /// A creator's node holding the `Users` that `sdl` defines.
    pub(crate) async fn with_sdl(sdl: &str) -> Self {
        Self::build(sdl, None).await
    }

    /// A creator's node in Vera mode on `chain`: a document it adds without
    /// an identity states in its signed first block that it has no owner.
    pub(crate) async fn in_vera_mode(chain: &Arc<Chain>) -> Self {
        Self::build(USERS_SDL, Some(chain.as_node(&key().did))).await
    }

    async fn build(sdl: &str, acp: Option<Arc<dyn DocumentACP>>) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Self::build_with_store(store, sdl, acp).await
    }

    /// A creator's node using this node's own Local ACP provider.
    pub(crate) async fn in_local_mode() -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store.clone()),
        )));
        Self::build_with_store(store, USERS_SDL, Some(acp)).await
    }

    async fn build_with_store(
        store: Arc<RegolithStore>,
        sdl: &str,
        acp: Option<Arc<dyn DocumentACP>>,
    ) -> Self {
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        if let Some(acp) = acp {
            db.set_document_acp(acp);
        }
        let version = db
            .add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap()
            .remove(0);
        Self {
            db,
            blocks: Arc::new(DefraBlockstore::new(store, false)),
            version,
        }
    }

    /// The provider the creator's node decides with.
    pub(crate) fn acp(&self) -> Arc<dyn DocumentACP> {
        self.db.document_acp().unwrap().clone()
    }

    fn document(&self) -> Document {
        Document::new(
            self.db
                .get_collection("Users")
                .unwrap()
                .unwrap()
                .schema_arc(),
        )
    }

    /// `by` creates a document named `name`.
    pub(crate) async fn create(&self, by: &Key, name: &str) -> (String, Composite) {
        let mut doc = self.document();
        doc.set("name", NormalValue::String(name.into())).unwrap();
        set_signing_config(Some(by.signing.clone()));
        let created = defra_core::signing::scope_broadcast_creator_did(
            None,
            AutoCommitMutator::new(self.db.clone()).create("Users", doc),
        )
        .await;
        set_signing_config(None);
        let created = created.unwrap();
        (
            created.doc_id.to_string(),
            (created.commit_cid.unwrap(), created.commit_block.unwrap()),
        )
    }

    /// `by` creates a signed document that sets no fields.
    pub(crate) async fn create_empty(&self, by: &Key) -> (String, Composite) {
        let doc = self.document();
        set_signing_config(Some(by.signing.clone()));
        let created = defra_core::signing::scope_broadcast_creator_did(
            None,
            AutoCommitMutator::new(self.db.clone()).create("Users", doc),
        )
        .await;
        set_signing_config(None);
        let created = created.unwrap();
        (
            created.doc_id.to_string(),
            (created.commit_cid.unwrap(), created.commit_block.unwrap()),
        )
    }

    /// A create signed by `by` whose blocks are prepared for a request that
    /// names nobody and which then runs for `owner`.
    pub(crate) async fn create_prepared_for_nobody_as(
        &self,
        by: &Key,
        owner: &Did,
        name: &str,
    ) -> query::error::Result<()> {
        let mut doc = self.document();
        doc.set("name", NormalValue::String(name.into())).unwrap();
        let mutator = AutoCommitMutator::new(self.db.clone());
        let nobody = defra_core::RequestContext::default().with_signing(Some(by.signing.clone()));
        let prepared = mutator
            .prepare_creates_as(&nobody, "Users", vec![doc])
            .await?
            .remove(0);
        let named = nobody.with_creator(Some(owner.to_string()));
        mutator
            .create_as(&named, "Users", prepared)
            .await
            .map(|_| ())
    }

    /// A document named `name`, created without an identity and unsigned.
    pub(crate) async fn create_unsigned(&self, name: &str) -> (String, Composite) {
        let mut doc = self.document();
        doc.set("name", NormalValue::String(name.into())).unwrap();
        let created = AutoCommitMutator::new(self.db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        (
            created.doc_id.to_string(),
            (created.commit_cid.unwrap(), created.commit_block.unwrap()),
        )
    }

    pub(crate) async fn update(&self, by: &Key, doc_id: &str, name: &str) -> Composite {
        let mut doc = self.document();
        doc.set_id(DocID::from_string(doc_id).unwrap());
        doc.set("name", NormalValue::String(name.into())).unwrap();
        set_signing_config(Some(by.signing.clone()));
        let updated = AutoCommitMutator::new(self.db.clone())
            .update(
                "Users",
                doc,
                ["name".to_owned()].into_iter().collect::<RapidHashSet<_>>(),
            )
            .await;
        set_signing_config(None);
        let updated = updated.unwrap();
        (updated.commit_cid.unwrap(), updated.commit_block.unwrap())
    }

    /// A composite with no field changes on top of `heads`, signed by `by`:
    /// a change on whichever branch `heads` names.
    pub(crate) async fn composite(
        &self,
        by: &Key,
        heads: Vec<Cid>,
        priority: u64,
        status: u8,
    ) -> Composite {
        let mut block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.version_id.clone(),
                priority,
                status,
            }),
            heads,
            vec![],
        );
        let value = by.private.sign(&block.to_dag_cbor().unwrap()).unwrap();
        let signature = Signature::new(
            SignatureHeader::new(
                SignatureType::EdDSA,
                hex::encode(by.private.public_key().raw()).into_bytes(),
            ),
            value,
        );
        let signature_cid = signature.generate_cid().unwrap();
        self.blocks
            .put(&signature_cid, &signature.to_dag_cbor().unwrap())
            .await
            .unwrap();
        block.signature = Some(signature_cid);
        let cid = block.generate_cid().unwrap();
        let bytes = Bytes::from(block.to_dag_cbor().unwrap());
        self.blocks.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    /// An unsigned composite on top of `heads`.
    pub(crate) async fn unsigned(&self, heads: Vec<Cid>, priority: u64) -> Composite {
        let block = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.version_id.clone(),
                priority,
                status: 1,
            }),
            heads,
            vec![],
        );
        let cid = block.generate_cid().unwrap();
        let bytes = Bytes::from(block.to_dag_cbor().unwrap());
        self.blocks.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    pub(crate) async fn delete(&self, by: &Key, doc_id: &str) -> Composite {
        set_signing_config(Some(by.signing.clone()));
        let deleted = AutoCommitMutator::new(self.db.clone())
            .delete("Users", &DocID::from_string(doc_id).unwrap())
            .await;
        set_signing_config(None);
        let deleted = deleted.unwrap();
        (deleted.commit_cid.unwrap(), deleted.commit_block.unwrap())
    }
}

/// A receiving node of the shared deployment, signing as `actor`, under an
/// identity of its own.
pub(crate) struct Receiver {
    collection_id: String,
    handler: AcpMergeHandler,
    blocks: Arc<Blocks>,
    pub(crate) db: Arc<DB>,
    pub(crate) identity: Did,
}

pub(crate) trait ReplicaAcpFactory:
    FnOnce(Arc<RegolithStore>) -> Arc<dyn DocumentACP>
{
}

impl<F> ReplicaAcpFactory for F where F: FnOnce(Arc<RegolithStore>) -> Arc<dyn DocumentACP> {}

impl Receiver {
    pub(crate) async fn open(
        chain: &Arc<Chain>,
        actor: &Did,
        replicas: Option<Arc<dyn ReplicaOwnership>>,
    ) -> Self {
        let acp = chain.as_node(actor);
        Self::open_with(move |_| acp, replicas, true).await
    }

    /// A node whose document ACP `acp` builds over its store; `strict` is
    /// the access a remote provider runs under.
    pub(crate) async fn open_with(
        acp: impl ReplicaAcpFactory,
        replicas: Option<Arc<dyn ReplicaOwnership>>,
        strict: bool,
    ) -> Self {
        Self::open_collection(USERS_SDL, acp, replicas, strict).await
    }

    /// A node holding the `Users` that `sdl` defines.
    pub(crate) async fn open_collection(
        sdl: &str,
        acp: impl ReplicaAcpFactory,
        replicas: Option<Arc<dyn ReplicaOwnership>>,
        strict: bool,
    ) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let acp = acp(store.clone());
        Self::build_collection(sdl, store, Some(acp), replicas, strict, None).await
    }

    pub(crate) async fn open_collection_without_acp(sdl: &str) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Self::build_collection(sdl, store, None, None, false, None).await
    }

    /// A node with no document ACP that merges at most `depth` revisions in
    /// one turn.
    pub(crate) async fn open_without_acp_at_merge_depth(depth: usize) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        Self::build_collection(USERS_SDL, store, None, None, false, Some(depth)).await
    }

    async fn build_collection(
        sdl: &str,
        store: Arc<RegolithStore>,
        acp: Option<Arc<dyn DocumentACP>>,
        replicas: Option<Arc<dyn ReplicaOwnership>>,
        strict: bool,
        merge_depth: Option<usize>,
    ) -> Self {
        let node =
            identity::RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
        let identity = node.did().unwrap();
        let db = Arc::new(
            DB::from_arc_with_options(store.clone(), DbOptions::new().with_node_identity(node))
                .unwrap(),
        );
        let collection_id = db
            .add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap()
            .remove(0)
            .collection_id;
        if let Some(ownership) = replicas {
            db.set_replica_registration(ReplicaRegistration::new(["Users"], ownership));
        }
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let handler = AcpMergeHandler::new(Arc::new(match merge_depth {
            Some(depth) => {
                DbMergeHandler::new_with_max_merge_depth(db.clone(), blocks.clone(), depth)
            }
            None => DbMergeHandler::new(db.clone(), blocks.clone()),
        }));
        if let Some(acp) = acp {
            handler.set_document_acp(acp);
        }
        handler.set_strict_replicated_doc_access(strict);
        Self {
            collection_id,
            handler,
            blocks,
            db,
            identity,
        }
    }

    pub(crate) fn set_document_acp(&self, acp: Arc<dyn DocumentACP>) {
        self.handler.set_document_acp(acp);
    }

    /// Whether the node runs the access a remote provider runs under.
    pub(crate) fn set_strict(&self, strict: bool) {
        self.handler.set_strict_replicated_doc_access(strict);
    }

    /// Copy `composite` and everything it reaches from `from`, then merge it.
    pub(crate) async fn receive(
        &self,
        from: &Source,
        doc_id: &str,
        composite: &Composite,
    ) -> MergeOutcome {
        self.try_receive(from, doc_id, composite).await.unwrap()
    }

    pub(crate) async fn try_receive(
        &self,
        from: &Source,
        doc_id: &str,
        composite: &Composite,
    ) -> Result<MergeOutcome, db::merge::merge_handler::MergeError> {
        self.try_receive_as(from, doc_id, composite, "did:key:z6MkCarrier")
            .await
    }

    /// Copy and merge `composite` as a carrier that names no creator, as one
    /// does for a document created without an identity.
    pub(crate) async fn receive_anonymous(
        &self,
        from: &Source,
        doc_id: &str,
        composite: &Composite,
    ) -> MergeOutcome {
        self.try_receive_as(from, doc_id, composite, "")
            .await
            .unwrap()
    }

    pub(crate) async fn receive_restore(
        &self,
        from: &Source,
        doc_id: &str,
        composite: &Composite,
        creator: &str,
    ) -> MergeOutcome {
        self.copy_blocks(from, composite).await;
        self.handler
            .handle_block(
                &composite.0,
                &composite.1,
                BlockMetadata::restore(doc_id, &self.collection_id, creator),
            )
            .await
            .unwrap()
    }

    async fn try_receive_as(
        &self,
        from: &Source,
        doc_id: &str,
        composite: &Composite,
        creator: &str,
    ) -> Result<MergeOutcome, db::merge::merge_handler::MergeError> {
        self.copy_blocks(from, composite).await;
        self.handler
            .handle_block(
                &composite.0,
                &composite.1,
                BlockMetadata::normal(doc_id, &self.collection_id, creator, Some("peer"), false),
            )
            .await
    }

    /// Copies `changes` to `doc_id` from `from`, then merges them as one batch.
    pub(crate) async fn receive_changes(
        &self,
        from: &Source,
        doc_id: &str,
        changes: &[Composite],
    ) -> Vec<MergeOutcome> {
        let mut blocks = Vec::with_capacity(changes.len());
        for change in changes {
            self.copy_blocks(from, change).await;
            blocks.push(MergeBlock {
                cid: change.0,
                block_data: change.1.clone(),
                doc_id: doc_id.to_owned(),
                collection_id: self.collection_id.clone(),
                creator: "did:key:z6MkCarrier".into(),
                sender_peer: Some("peer".into()),
                is_explicit_replicator: false,
                explicit_replay_authorization: None,
                verified_creator: None,
            });
        }
        self.handler
            .handle_block_batch(&blocks)
            .await
            .into_iter()
            .map(|outcome| outcome.unwrap())
            .collect()
    }

    /// Merges a collection block that links `composite`, which carries it
    /// here instead of a delivery of its own.
    pub(crate) async fn receive_linked(
        &self,
        from: &Source,
        composite: &Composite,
    ) -> MergeOutcome {
        self.copy_blocks(from, composite).await;
        let block = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: from.version.version_id.clone(),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", composite.0)],
        );
        let cid = block.generate_cid().unwrap();
        let bytes = block.to_dag_cbor().unwrap();
        self.blocks.put(&cid, &bytes).await.unwrap();
        self.handler
            .handle_block(
                &cid,
                &bytes,
                BlockMetadata::normal(
                    "",
                    &self.collection_id,
                    "did:key:z6MkCarrier",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .unwrap()
    }

    /// Takes the signature block of `composite` out of this node's store.
    pub(crate) async fn lose_signature(&self, composite: &Composite) -> (Cid, Bytes) {
        let signature = Block::from_dag_cbor(&composite.1)
            .unwrap()
            .signature
            .unwrap();
        let data = self.blocks.get(&signature).await.unwrap().unwrap();
        self.blocks.delete(&signature).await.unwrap();
        (signature, data)
    }

    pub(crate) fn collection_id(&self) -> &str {
        &self.collection_id
    }

    pub(crate) async fn put_block(&self, block: &(Cid, Bytes)) {
        self.blocks.put(&block.0, &block.1).await.unwrap();
    }

    /// Whether `composite` is a current head of `doc_id` on this node.
    pub(crate) async fn has_head(&self, doc_id: &str, composite: &Composite) -> bool {
        let txn = self.db.new_txn(true).await.unwrap();
        let short = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc_id)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        let prefix = storage::keys::headstore::HeadstoreDocKey::field_prefix(short, "C");
        let mut heads = db::block::heads::document::iterator(
            &txn.headstore().unwrap(),
            storage::corekv::IterOptions::new().with_prefix(prefix),
        )
        .await
        .unwrap();
        let mut found = false;
        while let Some(pair) = heads.next().await.unwrap() {
            found |= pair.key.ends_with(composite.0.to_string().as_bytes());
        }
        heads.close().await.unwrap();
        found
    }

    async fn copy_blocks(&self, from: &Source, composite: &Composite) {
        let mut pending = vec![composite.0];
        while let Some(cid) = pending.pop() {
            if self.blocks.get(&cid).await.unwrap().is_some() {
                continue;
            }
            let Some(data) = from.blocks.get(&cid).await.unwrap() else {
                continue;
            };
            if let Ok(block) = Block::from_dag_cbor(&data) {
                pending.extend(block.signature);
                pending.extend(block.links.iter().flatten().map(|link| link.link));
                pending.extend(block.heads.iter().flatten().copied());
            }
            self.blocks.put(&cid, &data).await.unwrap();
        }
    }

    /// Re-drive what is ready to be tried again.
    pub(crate) async fn redrive(&self) {
        self.handler.inner().redrive_deferred().await;
    }

    /// One pass of the bounded sweep over parked changes.
    pub(crate) async fn sweep_parked(&self) -> usize {
        self.handler.inner().sweep_parked_acp().await
    }

    /// Whether a merge stored `doc` on this node.
    pub(crate) async fn holds(&self, doc: &str) -> bool {
        let txn = self.db.new_txn(true).await.unwrap();
        db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc)
            .await
            .unwrap()
            .is_some()
    }

    pub(crate) fn acp(&self) -> Arc<dyn DocumentACP> {
        self.db.document_acp().unwrap().clone()
    }

    /// Submit what this node owes on `doc` as a replica.
    pub(crate) async fn settle(&self, doc: &str) -> acp::Result<()> {
        self.acp().settle_replica(POLICY, RESOURCE, doc).await
    }

    pub(crate) async fn owed(&self, doc: &str) -> acp::ReplicaOwed {
        self.acp()
            .replica_owed(POLICY, RESOURCE, doc)
            .await
            .unwrap()
    }
}

pub(crate) fn is_parked(outcome: &MergeOutcome) -> bool {
    matches!(outcome, MergeOutcome::Skipped { terminal: false, reason } if reason.starts_with("parked: "))
}

pub(crate) fn is_retry(outcome: &MergeOutcome) -> bool {
    matches!(
        outcome,
        MergeOutcome::Skipped {
            terminal: false,
            ..
        }
    )
}
