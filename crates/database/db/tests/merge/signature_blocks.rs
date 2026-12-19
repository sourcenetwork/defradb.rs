//! A merged block's signature blocks: the document owns them and they read
//! as merged, including the signature of a field block the receiver's
//! schema skips (`defra.orphan_gc.signature_owner`,
//! `defra.orphan_gc.signature_merged`).

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use crypto::PrivateKey as _;
use db::database::{DbOptions, DB};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, DAGLink, Signature, SignatureHeader, SignatureType};
use defra_core::merge::{MergeBlock, MergeHandler as _, MergeOutcome};
use document::{Document, NormalValue};
use storage::RegolithStore;

use super::replicated::{log_collection_id, logs, merge, stored, LOG_SDL};

/// `block` signed with `key`: its signature block stored in `blockstore`,
/// its own bytes and CID.
async fn signed(
    mut block: Block,
    key: &crypto::Ed25519PrivateKey,
    blockstore: &DefraBlockstore,
) -> (Cid, Vec<u8>, Cid) {
    let public_hex = hex::encode(key.public_key().raw());
    let signature = Signature::new(
        SignatureHeader::new(SignatureType::EdDSA, public_hex.as_bytes().to_vec()),
        key.sign(&block.to_dag_cbor().unwrap()).unwrap(),
    );
    let signature_cid = signature.generate_cid().unwrap();
    blockstore
        .put(&signature_cid, &signature.to_dag_cbor().unwrap())
        .await
        .unwrap();
    block.signature = Some(signature_cid);
    let bytes = block.to_dag_cbor().unwrap();
    (block.generate_cid().unwrap(), bytes, signature_cid)
}

#[test]
#[mantra_macros::req_test("defra.orphan_gc.signature_owner")]
#[mantra_macros::req_test("defra.orphan_gc.signature_merged")]
fn a_merged_document_owns_its_signature_blocks_and_they_read_as_merged() {
    workers::block_on(async {
        let sender_schema = logs();
        let scratch = Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            false,
        ));
        let mut doc = Document::new(sender_schema.clone());
        doc.set("address", NormalValue::String("a".to_string()))
            .unwrap();
        doc.set("blockNumber", NormalValue::Int(7)).unwrap();
        let built = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &sender_schema,
            &scratch,
        )
        .await
        .unwrap();

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store.clone(), DbOptions::new()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), LOG_SDL)
            .await
            .unwrap();
        let received = Arc::new(DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), received.clone());

        // Every block arrives signed, as from a signing node.
        let key = crypto::generate_ed25519().unwrap();
        let mut composite = Block::from_dag_cbor(&built.block).unwrap();
        let mut links = Vec::new();
        let mut signatures = Vec::new();
        for link in composite.links.take().unwrap() {
            let field =
                Block::from_dag_cbor(&scratch.get(&link.link).await.unwrap().unwrap()).unwrap();
            let (cid, bytes, signature) = signed(field, &key, &received).await;
            received.put(&cid, &bytes).await.unwrap();
            links.push(DAGLink {
                name: link.name,
                link: cid,
            });
            signatures.push(signature);
        }
        // Rebuilt, not patched: the identity view re-sorts links.
        composite = Block::new_with_options(
            composite.delta.clone(),
            composite.heads.take().unwrap_or_default(),
            links,
            None,
            None,
        );
        let (cid, bytes, signature) = signed(composite, &key, &received).await;
        // A DocID names its genesis composite: the signed one is what the
        // sender wrote and the receiver merges.
        let doc_id = db::block::builder::derive_doc_id(&cid);
        signatures.push(signature);
        received.put(&cid, &bytes).await.unwrap();
        for signature in &signatures {
            assert!(
                !received.is_merged(signature).await.unwrap(),
                "a received signature starts unmerged"
            );
        }

        let block = MergeBlock {
            cid,
            block_data: bytes::Bytes::from(bytes),
            doc_id: doc_id.clone(),
            collection_id: log_collection_id().to_string(),
            creator: "did:key:z6MkrSignatureTest".to_string(),
            sender_peer: Some("peer1".to_string()),
            is_explicit_replicator: false,
            explicit_replay_authorization: None,
            verified_creator: None,
        };
        assert_eq!(merge(&handler, &block).await, MergeOutcome::Merged);
        assert!(
            stored(&handler, log_collection_id(), &doc_id).await,
            "stored under the sender's DocID"
        );

        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        let document = vec![doc_id.clone()];
        for signature in &signatures {
            let owners =
                db::docid::map::get_doc_ids_for_block(&systemstore, &signature.to_string())
                    .await
                    .unwrap();
            assert_eq!(owners, document, "{signature} is owned by the document");
            assert!(
                received.is_merged(signature).await.unwrap(),
                "{signature} reads as merged"
            );
        }
    })
    .unwrap()
}

/// A blockstore where the second read of `once` fails, as a transient storage
/// error while the document's ID is resolved would: the key prefetch reads
/// the field block first, the ID resolution second, the field merge third.
struct FailsDuringIdentityRead<B> {
    inner: B,
    once: Cid,
    reads: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl<B> blockstore::Blockstore for FailsDuringIdentityRead<B>
where
    B: blockstore::Blockstore,
{
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        if *cid == self.once && self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            return Err(blockstore::Error::Storage(storage::Error::Other(
                "link read failed".to_string(),
            )));
        }
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

/// A transient read failure on a linked Blob field block must fail the merge:
/// swallowed, it derives an ID from the stored link CID and persists the
/// document under it.
#[test]
fn a_genesis_whose_blob_field_block_read_fails_fails_the_merge() {
    workers::block_on(async {
        const SDL: &str = "type Recording { title: String audio: Blob }";
        let sender_schema = crate::common::schema::parsed(SDL);
        let scratch = Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            false,
        ));
        let mut doc = Document::new(sender_schema.clone());
        doc.set("title", NormalValue::String("talk".to_string()))
            .unwrap();
        doc.set(
            "audio",
            NormalValue::Blob(defra_core::BlobValue::inline(b"hello".to_vec())),
        )
        .unwrap();
        let built = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            &sender_schema,
            &scratch,
        )
        .await
        .unwrap();
        let composite = Block::from_dag_cbor(&built.block).unwrap();
        let blob_link = composite
            .links
            .as_deref()
            .unwrap()
            .iter()
            .find(|link| link.name == "audio")
            .unwrap()
            .link;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store.clone(), DbOptions::new()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let received = Arc::new(DefraBlockstore::new(store.clone(), true));
        for link in composite.links.as_deref().unwrap() {
            let data = scratch.get(&link.link).await.unwrap().unwrap();
            received.put(&link.link, &data).await.unwrap();
        }
        received.put(&built.cid, &built.block).await.unwrap();
        let flaky = Arc::new(FailsDuringIdentityRead {
            inner: DefraBlockstore::new(store.clone(), true),
            once: blob_link,
            reads: std::sync::atomic::AtomicUsize::new(0),
        });
        let handler = DbMergeHandler::new(db.clone(), flaky);

        let metadata = defra_core::merge::BlockMetadata::normal(
            &built.doc_id,
            &sender_schema.collection_id,
            "did:key:z6MkrSignatureTest",
            Some("peer1"),
            false,
        );
        let result = handler
            .handle_block(&built.cid, &built.block.clone(), metadata)
            .await;
        let wrong_doc_id = db::block::builder::derive_doc_id(&built.cid);
        assert_ne!(wrong_doc_id, built.doc_id, "the identity view moves the ID");
        assert!(
            matches!(&result, Err(db::merge::MergeError::Storage(_))),
            "a transient read of a linked block fails the merge: {result:?}"
        );
        assert!(
            !stored(&handler, &sender_schema.collection_id, &wrong_doc_id).await,
            "nothing persists under a DocID derived from the stored link CID"
        );
        assert!(
            !stored(&handler, &sender_schema.collection_id, &built.doc_id).await,
            "nothing persists for a merge that failed"
        );
    })
    .unwrap()
}
