//! A document's encryption key under a policy: the blocks a peer sends for
//! documents of that policy's collection, judged as acp1.5 judges them, and
//! whether naming another document's key in them makes the node release it.
//! The key belongs to the private document B of the holder of key 1; the
//! peer holds key 3.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::access::relationships::{ActionBody, CreateBody, SubjectBody, TupleBody};
use db::merge::merge_handler::{DbMergeHandler, MergeError};
use db::{DbBlockDocIDResolver, DbDocCollectionLookup};
use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use document::NormalValue;
use identity::Did;
use kms::{
    BlockDocIDResolver as _, DefraKms, EncryptionCid, FetchEncryptionKeyRequest, KeyScope,
    KmsService, MemoryKeyStore, NacDacPolicy, PeerIdentity, RequestContext,
};
use storage::RegolithStore;

use super::policy_store::key;
use super::relationships::{did, node, op, Node};

const MALLORY: u8 = 3;

struct Holder {
    node: Node,
    kms: Arc<DefraKms>,
    handler: DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>,
    blockstore: Arc<DefraBlockstore<RegolithStore>>,
    version: String,
    victim: String,
    key_cid: EncryptionCid,
}

fn cbor(value: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&NormalValue::String(value.into()), &mut bytes).unwrap();
    bytes
}

fn create(node: &Node, doc: &str) -> ActionBody {
    ActionBody::Create(CreateBody {
        object: doc.to_owned(),
        collection: node.collection.clone(),
        links: vec![],
    })
}

fn admin(doc: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: "admin".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// Node N: B created by key 1 and merged, its create held, and a key N
/// generated for B, recorded as B's the way a local write records it.
async fn holder() -> Holder {
    let node = node().await;
    let kms = Arc::new(DefraKms::new(
        Arc::new(MemoryKeyStore::new()),
        Vec::new(),
        Arc::new(NacDacPolicy::new(
            node.acp.clone(),
            Arc::new(DbDocCollectionLookup::new(node.db.clone())),
        )),
        Arc::new(DbBlockDocIDResolver::new(node.db.clone())),
        Did::new(did(9)).unwrap(),
    ));
    node.db.set_kms(kms.clone());
    let blockstore = Arc::new(DefraBlockstore::new(node.store.clone(), false));
    let handler = DbMergeHandler::new(node.db.clone(), blockstore.clone());
    handler.set_kms(kms.clone());
    let version = node
        .db
        .get_collection("Users")
        .unwrap()
        .unwrap()
        .version_id()
        .to_owned();
    let mut holder = Holder {
        node,
        kms,
        handler,
        blockstore,
        version,
        victim: String::new(),
        key_cid: Cid::default(),
    };

    let first = holder.block(1, "B", 1, &[], None, None).await;
    let victim = db::block::builder::derive_doc_id(&first.0);
    let (_, created) = op(&holder.node, 1, create(&holder.node, &victim), &[]);
    holder.receive(vec![created]).await;
    assert!(holder.merge(&victim, &first, 1).await.unwrap().is_merged());

    let (key_cid, _) = holder
        .kms
        .generate_key(
            &RequestContext::anonymous(),
            KeyScope::Document {
                doc_id: victim.clone(),
                field: None,
            },
        )
        .await
        .unwrap();
    let txn = holder.node.db.new_txn(false).await.unwrap();
    db::docid::map::set_block_doc_id_mapping(
        &txn.systemstore().unwrap(),
        &key_cid.to_string(),
        &victim,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    holder.victim = victim;
    holder.key_cid = key_cid;
    holder
}

impl Holder {
    async fn put(&self, block: &Block) -> (Cid, Vec<u8>) {
        let bytes = block.to_dag_cbor().unwrap();
        let cid = block.generate_cid().unwrap();
        self.blockstore.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    /// A composite signed by key `byte` setting `name` to `name`, on `heads`, pinning
    /// `pin`, naming `encryption` in its own `encryption` field.
    async fn block(
        &self,
        byte: u8,
        name: &str,
        priority: u64,
        heads: &[Cid],
        pin: Option<&[Cid]>,
        encryption: Option<Cid>,
    ) -> (Cid, Vec<u8>) {
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_owned(),
                priority,
                collection_version_id: self.version.clone(),
                data: cbor(name),
            }),
            vec![],
            vec![],
        );
        let (field_cid, _) = self.put(&field).await;
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.clone(),
                priority,
                status: 1,
            }),
            heads.to_vec(),
            vec![DAGLink::new("name", field_cid)],
        );
        composite.pin = pin.map(|pin| pin.iter().map(ToString::to_string).collect());
        composite.encryption = encryption;
        let (sig_cid, sig) = db::block::builder::compute_signature(&composite, &key(byte).0)
            .unwrap()
            .unwrap();
        self.blockstore.put(&sig_cid, &sig).await.unwrap();
        composite.signature = Some(sig_cid);
        self.put(&composite).await
    }

    async fn merge(
        &self,
        doc_id: &str,
        (cid, bytes): &(Cid, Vec<u8>),
        byte: u8,
    ) -> Result<MergeOutcome, MergeError> {
        let author = did(byte);
        self.handler
            .handle_block(
                cid,
                bytes,
                BlockMetadata::normal(doc_id, &self.node.collection, &author, Some("peer"), false),
            )
            .await
    }

    async fn receive(&self, operations: Vec<db::access::relationships::OperationBlocks>) {
        self.node
            .db
            .receive_relationship_operations(&self.node.policy, operations)
            .await
            .unwrap();
        self.node.db.drain_document_judgements().await.unwrap();
    }

    /// Whether a peer that authenticated as the holder of key `byte` (or no
    /// one) is served B's key.
    async fn served(&self, byte: Option<u8>) -> bool {
        let actor = byte.map(did);
        let requester = crypto::encryption::hybrid_ecies::RequestKey::generate();
        let request = FetchEncryptionKeyRequest {
            identity: actor.clone().unwrap_or_default().into_bytes(),
            links: vec![self.key_cid.to_bytes()],
            ephemeral_public_key: requester.public_key(),
            explicit_replay_capability: None,
        };
        let from = PeerIdentity {
            peer_id: "mallory".into(),
            authenticated_did: actor.map(|actor| Did::new(actor).unwrap()),
            explicit_replay_authorization: None,
        };
        let reply = self.kms.serve_request(from, request).await.unwrap();
        reply.links == vec![self.key_cid.to_bytes()]
    }

    async fn key_owners(&self) -> Vec<String> {
        DbBlockDocIDResolver::new(self.node.db.clone())
            .owners_of_block(&self.key_cid)
            .await
            .unwrap()
            .into_iter()
            .map(|owner| owner.doc_id)
            .collect()
    }

    /// Asserts B's key goes to B's owner and to neither Mallory nor an
    /// anonymous peer.
    async fn assert_key_withheld(&self) {
        assert!(self.served(Some(1)).await, "B's owner is served its key");
        let mut served = Vec::new();
        if self.served(Some(MALLORY)).await {
            served.push("Mallory");
        }
        if self.served(None).await {
            served.push("an anonymous peer");
        }
        assert!(served.is_empty(), "B's key was served to {served:?}");
    }

    /// Mallory's genesis for a new document naming B's key, pinning `pin`;
    /// its DocID and the merge's result.
    async fn plant(&self, pin: Option<&[Cid]>) -> (String, Result<MergeOutcome, MergeError>) {
        let block = self
            .block(MALLORY, "planted", 1, &[], pin, Some(self.key_cid))
            .await;
        let doc = db::block::builder::derive_doc_id(&block.0);
        let result = self.merge(&doc, &block, MALLORY).await;
        (doc, result)
    }
}

#[test]
fn b_key_is_withheld_before_any_crafted_block() {
    workers::block_on(async {
        let holder = holder().await;
        assert_eq!(holder.key_owners().await, vec![holder.victim.clone()]);
        holder.assert_key_withheld().await;
    })
    .unwrap()
}

#[test]
#[ignore = "the genesis is merged with no create held and its document is recorded as an owner of B's key; N withholds the key itself from Mallory and from an anonymous peer"]
fn a_genesis_whose_create_never_arrived_does_not_release_a_named_key() {
    workers::block_on(async {
        let holder = holder().await;
        let (doc, result) = holder.plant(None).await;
        assert!(
            result.as_ref().is_ok_and(MergeOutcome::is_merged),
            "{result:?}"
        );
        holder.assert_key_withheld().await;
        assert!(
            !holder.key_owners().await.contains(&doc),
            "recorded as an owner of B's key"
        );
    })
    .unwrap()
}

#[test]
#[ignore = "the genesis pinning an operation N does not hold is merged and its document is recorded as an owner of B's key; N withholds the key itself from Mallory and from an anonymous peer"]
fn a_genesis_waiting_on_an_unknown_pin_does_not_release_a_named_key() {
    workers::block_on(async {
        let holder = holder().await;
        let unknown =
            defra_core::block::generate_cid_from_bytes(b"an operation N does not hold").unwrap();
        let (doc, result) = holder.plant(Some(&[unknown])).await;
        assert!(
            result.as_ref().is_ok_and(MergeOutcome::is_merged),
            "{result:?}"
        );
        holder.assert_key_withheld().await;
        assert!(
            !holder.key_owners().await.contains(&doc),
            "recorded as an owner of B's key"
        );
    })
    .unwrap()
}

#[test]
#[ignore = "Mallory's own document, whose genesis names B's key, is recorded as an owner of it and N serves B's key to Mallory (an anonymous peer is refused it)"]
fn a_document_of_ones_own_does_not_release_a_key_it_names() {
    workers::block_on(async {
        let holder = holder().await;
        let block = holder
            .block(MALLORY, "her own", 1, &[], None, Some(holder.key_cid))
            .await;
        let doc = db::block::builder::derive_doc_id(&block.0);
        let (_, created) = op(&holder.node, MALLORY, create(&holder.node, &doc), &[]);
        holder.receive(vec![created]).await;
        let outcome = holder.merge(&doc, &block, MALLORY).await.unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
        holder.node.db.drain_document_judgements().await.unwrap();

        holder.assert_key_withheld().await;
        assert!(
            !holder.key_owners().await.contains(&doc),
            "recorded as an owner of B's key"
        );
    })
    .unwrap()
}

#[test]
#[ignore = "a block void when it arrives (its author revoked after the operation it pins) still records its document as an owner of the key it names"]
fn a_void_block_records_no_key() {
    workers::block_on(async {
        let holder = holder().await;
        let node = &holder.node;
        let first = holder.block(1, "X", 1, &[], None, None).await;
        let doc = db::block::builder::derive_doc_id(&first.0);
        let (c, created) = op(node, 1, create(node, &doc), &[]);
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, MALLORY)), &[c]);
        let (_, revoked) = op(node, 1, ActionBody::Revoke(admin(&doc, MALLORY)), &[g]);
        let outcome = holder.merge(&doc, &first, 1).await;
        assert!(
            outcome.as_ref().is_ok_and(MergeOutcome::is_merged),
            "{outcome:?}"
        );
        holder.receive(vec![created, granted, revoked]).await;

        let late = holder
            .block(
                MALLORY,
                "late",
                2,
                &[first.0],
                Some(&[g]),
                Some(holder.key_cid),
            )
            .await;
        let outcome = holder.merge(&doc, &late, MALLORY).await;
        holder.node.db.drain_document_judgements().await.unwrap();

        assert!(
            !holder.key_owners().await.contains(&doc),
            "recorded as an owner of B's key ({outcome:?})"
        );
    })
    .unwrap()
}
