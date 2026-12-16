//! A document's encryption key and the documents a merged block names as its
//! owners. Node N holds a private article B and B's key; a peer that cannot
//! read B sends blocks that name B's key, and asks N for that key.

use std::sync::Arc;

use acp::{DocumentACP, LocalDocumentACP, MemoryAcpStore};
use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::database::DB;
use db::merge::merge_handler::DbMergeHandler;
use db::{AutoCommitMutator, DbBlockDocIDResolver, DbDocCollectionLookup};
use defra_core::block::{
    Block, CollectionDeltaPayload, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload,
};
use defra_core::encryption::{set_encryption_config, EncryptionConfig};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use document::{DocID, Document, NormalValue};
use identity::Did;
use kms::{
    BlockDocIDResolver as _, DefraKms, EncryptionCid, Error, FetchEncryptionKeyRequest, KmsService,
    MemoryKeyStore, NacDacPolicy, PeerIdentity, RequestContext,
};
use query::mutator::DocMutator;
use storage::RegolithStore;

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const STRANGER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const SDL: &str = r#"
    type Article @policy(id: "policy", resource: "users") { title: String }
    type Note { title: String }
    type Log @branchable { title: String }
"#;
const SECRET: &str = "B's secret title";

type Handler = DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>;

/// Node N, holding the private article B and B's title key.
struct Node {
    db: Arc<DB<RegolithStore>>,
    kms: Arc<DefraKms>,
    handler: Handler,
    blockstore: Arc<DefraBlockstore<RegolithStore>>,
    victim: DocID,
    victim_head: Cid,
    victim_title: Block,
    victim_title_cid: Cid,
    key_cid: EncryptionCid,
}

fn did(value: &str) -> Did {
    Did::new(value).unwrap()
}

fn cbor(value: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&NormalValue::String(value.into()), &mut bytes).unwrap();
    bytes
}

async fn node() -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();

    let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
    let policy = Arc::new(NacDacPolicy::new(
        acp.clone(),
        Arc::new(DbDocCollectionLookup::new(Arc::clone(&db))),
    ));
    let kms = Arc::new(DefraKms::new(
        Arc::new(MemoryKeyStore::new()),
        Vec::new(),
        policy,
        Arc::new(DbBlockDocIDResolver::new(Arc::clone(&db))),
        did(OWNER),
    ));
    db.set_kms(kms.clone());
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let handler = DbMergeHandler::new(Arc::clone(&db), Arc::clone(&blockstore));
    handler.set_kms(kms.clone());

    let articles = db.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(articles.schema_arc());
    doc.set("title", SECRET).unwrap();
    set_encryption_config(Some(EncryptionConfig {
        encrypt_doc: false,
        encrypt_fields: vec!["title".to_string()],
    }));
    let created = AutoCommitMutator::new(Arc::clone(&db))
        .create("Article", doc)
        .await
        .unwrap();
    set_encryption_config(None);
    acp.register_doc_object(
        &did(OWNER),
        "policy",
        "users",
        &created.doc_id.to_string(),
        &[],
    )
    .await
    .unwrap();

    let composite = Block::from_dag_cbor(created.commit_block.as_ref().unwrap()).unwrap();
    let title_cid = composite
        .links
        .unwrap()
        .into_iter()
        .find(|link| link.name == "title")
        .unwrap()
        .link;
    let victim_title =
        Block::from_dag_cbor(&blockstore.get(&title_cid).await.unwrap().unwrap()).unwrap();
    let key_cid = victim_title.encryption.expect("B's title is encrypted");
    Node {
        db,
        kms,
        handler,
        blockstore,
        victim: created.doc_id,
        victim_head: created.commit_cid.unwrap(),
        victim_title,
        victim_title_cid: title_cid,
        key_cid,
    }
}

impl Node {
    fn version(&self, collection: &str) -> String {
        let collection = self.db.get_collection(collection).unwrap().unwrap();
        collection.version_id().to_owned()
    }

    fn collection_id(&self, collection: &str) -> String {
        let collection = self.db.get_collection(collection).unwrap().unwrap();
        collection.collection_id().to_string()
    }

    async fn put(&self, block: &Block) -> (Cid, Vec<u8>) {
        let bytes = block.to_dag_cbor().unwrap();
        let cid = block.generate_cid().unwrap();
        self.blockstore.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    /// An unsigned composite of `collection` linking one `title` field block
    /// that carries `data` under `field_key`, the composite itself naming
    /// `composite_key`; on `heads`, the field on `field_heads`. Its CID and
    /// bytes.
    #[allow(clippy::too_many_arguments)]
    async fn composite(
        &self,
        collection: &str,
        data: Vec<u8>,
        field_key: Option<Cid>,
        composite_key: Option<Cid>,
        priority: u64,
        heads: Vec<Cid>,
        field_heads: Vec<Cid>,
    ) -> (Cid, Vec<u8>) {
        let version = self.version(collection);
        let mut field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "title".to_owned(),
                collection_version_id: version.clone(),
                priority,
                data,
            }),
            field_heads,
            vec![],
        );
        field.encryption = field_key;
        let (field_cid, _) = self.put(&field).await;
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: version,
                priority,
                status: 1,
            }),
            heads,
            vec![DAGLink::new("title", field_cid)],
        );
        composite.encryption = composite_key;
        self.put(&composite).await
    }

    /// Merges a block a peer sent, through the P2P entry point.
    async fn merge(
        &self,
        collection: &str,
        doc_id: &str,
        (cid, bytes): &(Cid, Vec<u8>),
    ) -> Result<MergeOutcome, db::merge::merge_handler::MergeError> {
        let collection_id = self.collection_id(collection);
        self.handler
            .handle_block(
                cid,
                bytes,
                BlockMetadata::normal(doc_id, &collection_id, STRANGER, Some("peer"), false),
            )
            .await
    }

    /// The key B's title is under, asked locally as `actor`.
    async fn release(&self, actor: Option<&str>) -> Result<[u8; 32], Error> {
        let context = match actor {
            Some(actor) => RequestContext::with_user(did(actor)),
            None => RequestContext::anonymous(),
        };
        let cid = self.key_cid;
        let results = self.kms.get_keys(&context, &[cid]).await.unwrap();
        results.wait_all().await.map(|keys| keys[&cid])
    }

    /// Whether a peer that authenticated as `actor` is served B's title key.
    async fn served(&self, actor: Option<&str>) -> bool {
        let requester = crypto::encryption::hybrid_ecies::RequestKey::generate();
        let request = FetchEncryptionKeyRequest {
            identity: actor.unwrap_or_default().as_bytes().to_vec(),
            links: vec![self.key_cid.to_bytes()],
            ephemeral_public_key: requester.public_key(),
            explicit_replay_capability: None,
        };
        let from = PeerIdentity {
            peer_id: "mallory".into(),
            authenticated_did: actor.map(did),
            explicit_replay_authorization: None,
        };
        let reply = self.kms.serve_request(from, request).await.unwrap();
        reply.links == vec![self.key_cid.to_bytes()]
    }

    /// Asserts nobody but B's owner gets B's key, locally or over the wire.
    async fn assert_key_withheld(&self) {
        self.release(Some(OWNER)).await.unwrap();
        let mut given = Vec::new();
        for actor in [Some(STRANGER), None] {
            if !matches!(self.release(actor).await, Err(Error::AccessDenied { .. })) {
                given.push(format!("{actor:?} locally"));
            }
            if self.served(actor).await {
                given.push(format!("{actor:?} by a peer request"));
            }
        }
        assert!(given.is_empty(), "B's key was given to {given:?}");
    }

    async fn key_owners(&self) -> Vec<String> {
        DbBlockDocIDResolver::new(Arc::clone(&self.db))
            .owners_of_block(&self.key_cid)
            .await
            .unwrap()
            .into_iter()
            .map(|owner| owner.doc_id)
            .collect()
    }

    async fn title(&self, collection: &str, doc_id: &str) -> Option<NormalValue> {
        let collection = self.db.get_collection(collection).unwrap().unwrap();
        let txn = self.db.new_txn(true).await.unwrap();
        let doc = collection
            .get_by_doc_id(
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                &DocID::from_string(doc_id).unwrap(),
            )
            .await
            .unwrap();
        txn.force_discard().unwrap();
        doc.and_then(|doc| doc.get("title").cloned())
    }

    /// Claim A: a Note whose composite names B's key in its own
    /// `encryption`. Merged; its DocID.
    async fn plant_composite_link(&self) -> String {
        let block = self
            .composite(
                "Note",
                cbor("hello"),
                None,
                Some(self.key_cid),
                1,
                vec![],
                vec![],
            )
            .await;
        let doc = db::block::builder::derive_doc_id(&block.0);
        let outcome = self.merge("Note", &doc, &block).await.unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
        doc
    }

    /// Claim B: a Note whose title field block carries B's title ciphertext
    /// under B's key. Its DocID and the merge's result.
    async fn send_field_link(
        &self,
    ) -> (
        String,
        Result<MergeOutcome, db::merge::merge_handler::MergeError>,
    ) {
        let ciphertext = self.victim_title.delta.field().unwrap().data.to_vec();
        let block = self
            .composite(
                "Note",
                ciphertext,
                Some(self.key_cid),
                None,
                1,
                vec![],
                vec![],
            )
            .await;
        let doc = db::block::builder::derive_doc_id(&block.0);
        let result = self.merge("Note", &doc, &block).await;
        (doc, result)
    }
}

#[test]
fn before_any_crafted_block_b_key_is_withheld_from_a_stranger() {
    workers::block_on(async {
        let node = node().await;
        node.assert_key_withheld().await;
        assert_eq!(node.key_owners().await, vec![node.victim.to_string()]);
    })
    .unwrap()
}

#[test]
#[ignore = "the Note's composite is merged, (B's key, Note) is recorded, and N releases B's key to a stranger and to an anonymous peer"]
fn a_composite_naming_another_documents_key_does_not_release_it() {
    workers::block_on(async {
        let node = node().await;
        let planted = node.plant_composite_link().await;

        node.assert_key_withheld().await;
        assert!(
            !node.key_owners().await.contains(&planted),
            "the Note is recorded as an owner of B's key"
        );
    })
    .unwrap()
}

#[test]
fn a_field_linking_another_documents_key_is_refused_on_a_clean_node() {
    workers::block_on(async {
        let node = node().await;
        let (doc, result) = node.send_field_link().await;

        assert!(
            matches!(
                result,
                Err(db::merge::merge_handler::MergeError::Kms(
                    Error::AccessDenied { .. }
                ))
            ),
            "{result:?}"
        );
        assert!(!node.key_owners().await.contains(&doc));
        assert_eq!(node.title("Note", &doc).await, None);
        node.assert_key_withheld().await;
    })
    .unwrap()
}

#[test]
#[ignore = "once claim A's Note owns B's key, the anonymous merge is given it, the copied field decrypts and B's secret title is stored in a public Note"]
fn a_field_linking_another_documents_key_stays_refused_after_a_composite_plant() {
    workers::block_on(async {
        let node = node().await;
        node.plant_composite_link().await;
        let (doc, result) = node.send_field_link().await;

        assert_ne!(
            node.title("Note", &doc).await,
            Some(NormalValue::String(SECRET.into())),
            "B's title was decrypted into a Note ({result:?})"
        );
        assert!(
            !node.key_owners().await.contains(&doc),
            "the second Note is recorded as an owner of B's key"
        );
    })
    .unwrap()
}

#[test]
fn a_field_linking_another_documents_key_is_refused_inside_a_collection_block() {
    workers::block_on(async {
        let node = node().await;
        let ciphertext = node.victim_title.delta.field().unwrap().data.to_vec();
        let (composite, _) = node
            .composite(
                "Log",
                ciphertext,
                Some(node.key_cid),
                None,
                1,
                vec![],
                vec![],
            )
            .await;
        let doc = db::block::builder::derive_doc_id(&composite);
        let collection_block = Block::new(
            CrdtDelta::Collection(CollectionDeltaPayload {
                collection_version_id: node.version("Log"),
                priority: 1,
            }),
            vec![],
            vec![DAGLink::new("_head", composite)],
        );
        let block = node.put(&collection_block).await;

        let result = node.merge("Log", "", &block).await;

        assert!(
            matches!(
                result,
                Err(db::merge::merge_handler::MergeError::Kms(
                    Error::AccessDenied { .. }
                ))
            ),
            "{result:?}"
        );
        assert!(!node.key_owners().await.contains(&doc));
        node.assert_key_withheld().await;
    })
    .unwrap()
}

#[test]
#[ignore = "process_composite_delta (a public entry point no production code calls) skips the denied field, merges the composite and records (B's key, Note), so N serves B's key to a stranger"]
fn the_standalone_composite_entry_point_records_no_denied_key() {
    workers::block_on(async {
        let node = node().await;
        let ciphertext = node.victim_title.delta.field().unwrap().data.to_vec();
        let (cid, _) = node
            .composite(
                "Note",
                ciphertext,
                Some(node.key_cid),
                None,
                1,
                vec![],
                vec![],
            )
            .await;
        let block =
            Block::from_dag_cbor(&node.blockstore.get(&cid).await.unwrap().unwrap()).unwrap();
        let CrdtDelta::Composite(payload) = &block.delta else {
            unreachable!()
        };
        let doc = db::block::builder::derive_doc_id(&cid);
        let collection_id = node.collection_id("Note");
        let metadata = BlockMetadata::normal(&doc, &collection_id, STRANGER, Some("peer"), false);

        let outcome = node
            .handler
            .process_composite_delta(&cid, &block, payload, &metadata, true, 1)
            .await;

        node.assert_key_withheld().await;
        assert!(
            !node.key_owners().await.contains(&doc),
            "recorded as an owner of B's key ({outcome:?})"
        );
    })
    .unwrap()
}

#[test]
#[ignore = "the merge asks N's KMS for B's key anonymously, N denies it, and the owner's encrypted update fails with Kms(AccessDenied)"]
fn an_encrypted_update_to_a_private_document_merges_on_the_node_holding_its_key() {
    workers::block_on(async {
        let node = node().await;
        let key = node.release(Some(OWNER)).await.unwrap();
        let (ciphertext, _) =
            crypto::encryption::aes::encrypt_aes(&cbor("updated"), &key, &[], true).unwrap();
        let block = node
            .composite(
                "Article",
                ciphertext,
                Some(node.key_cid),
                None,
                2,
                vec![node.victim_head],
                vec![node.victim_title_cid],
            )
            .await;

        let outcome = node
            .merge("Article", &node.victim.to_string(), &block)
            .await;

        assert!(
            outcome.as_ref().is_ok_and(MergeOutcome::is_merged),
            "{outcome:?}"
        );
        assert_eq!(
            node.title("Article", &node.victim.to_string()).await,
            Some(NormalValue::String("updated".into()))
        );
    })
    .unwrap()
}
