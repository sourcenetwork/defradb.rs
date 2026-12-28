//! A synced sealed `Blob` value leaves its piece key on the receiver.

use std::sync::Arc;

use blockstore::Blockstore as _;
use bytes::Bytes;
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use db::AutoCommitMutator;
use defra_core::block::Block;
use defra_core::encryption::EncryptionConfig;
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_core::{BlobValue, RequestContext, SealRef};
use document::{DocID, Document, NormalValue};
use query::fetcher::{read_blob_bytes, BlobSource};
use query::mutator::DocMutator;

use super::blob_pieces::{node, Node};
use crate::common::schema::parsed;

pub(crate) const SDL: &str = "type Recording { title: String audio: Blob }";
pub(crate) const LARGE: usize = 200 * 1024;

pub(crate) fn bytes(seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..LARGE)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

pub(crate) fn blob(plain: &[u8]) -> NormalValue {
    NormalValue::Blob(BlobValue::inline(plain.to_vec()))
}

pub(crate) async fn recording_node() -> Node {
    let node = node();
    node.db
        .add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    node
}

async fn create(node: &Node, plain: &[u8]) -> DocID {
    let mut doc = Document::new(parsed(SDL));
    doc.set("title", NormalValue::String("talk".into()))
        .unwrap();
    doc.set("audio", blob(plain)).unwrap();
    let context = RequestContext::default().with_encryption(Some(EncryptionConfig {
        encrypt_doc: true,
        encrypt_fields: Vec::new(),
    }));
    AutoCommitMutator::new(Arc::clone(&node.db))
        .create_as(&context, "Recording", doc)
        .await
        .unwrap()
        .doc_id
}

pub(crate) async fn stored(node: &Node, doc_id: &DocID) -> Document {
    AutoCommitMutator::new(Arc::clone(&node.db))
        .get_for_update("Recording", doc_id)
        .await
        .unwrap()
        .expect("the document is stored")
}

pub(crate) async fn update(node: &Node, doc_id: &DocID, plain: &[u8]) {
    let mut doc = stored(node, doc_id).await;
    doc.set("audio", blob(plain)).unwrap();
    AutoCommitMutator::new(Arc::clone(&node.db))
        .update("Recording", doc, ["audio".to_owned()].into_iter().collect())
        .await
        .unwrap();
}

async fn seal(node: &Node, doc_id: &DocID) -> SealRef {
    match stored(node, doc_id).await.get("audio") {
        Some(NormalValue::Blob(value)) => value.seal().expect("the audio is sealed"),
        other => panic!("audio is not a blob: {other:?}"),
    }
}

async fn key(node: &Node, seal: SealRef) -> Option<[u8; 32]> {
    let key = node.db.piece_store().seal(seal).await.unwrap()?;
    Some(key.as_bytes().as_slice().try_into().unwrap())
}

async fn heads(node: &Node, doc_id: &DocID) -> Vec<(Cid, Bytes)> {
    db::merge::replication::load_document_head_blocks(&node.db, &doc_id.to_string())
        .await
        .unwrap()
}

/// Copies the composite, the blocks it links and their field keys, then merges it.
async fn receive(from: &Node, to: &Node, doc_id: &DocID, (cid, head): &(Cid, Bytes)) {
    let collection = from.db.get_collection("Recording").unwrap().unwrap();
    for link in Block::from_dag_cbor(head).unwrap().links.iter().flatten() {
        let data = from.blockstore.get(&link.link).await.unwrap().unwrap();
        if let Some(key) = Block::from_dag_cbor(&data).unwrap().encryption {
            let held = from
                .blockstore
                .get(&key)
                .await
                .unwrap()
                .expect("the field key");
            to.blockstore.put(&key, &held).await.unwrap();
        }
        to.blockstore.put(&link.link, &data).await.unwrap();
    }
    to.blockstore.put(cid, head).await.unwrap();
    let outcome = DbMergeHandler::new(to.db.clone(), to.blockstore.clone())
        .handle_block(
            cid,
            head,
            BlockMetadata::normal(
                &doc_id.to_string(),
                collection.collection_id(),
                "peer-did",
                Some("peer"),
                false,
            ),
        )
        .await
        .unwrap();
    assert!(outcome.is_merged(), "got {outcome:?}");
}

#[test]
fn a_receiver_keeps_the_key_and_opens_the_value_once_it_holds_the_pieces() {
    workers::block_on(async {
        let (writer, receiver) = (recording_node().await, recording_node().await);
        let plain = bytes(1);
        let doc_id = create(&writer, &plain).await;
        for head in heads(&writer, &doc_id).await {
            receive(&writer, &receiver, &doc_id, &head).await;
        }

        let sealed = seal(&writer, &doc_id).await;
        assert_eq!(seal(&receiver, &doc_id).await, sealed);
        let held = key(&receiver, sealed).await;
        assert!(held.is_some(), "the receiver keeps the key");
        assert!(held == key(&writer, sealed).await, "it is the writer's key");

        let list = writer
            .db
            .piece_store()
            .require_list(sealed.root)
            .await
            .unwrap();
        for entry in list.entries() {
            let piece = writer
                .db
                .piece_store()
                .get(entry.hash())
                .await
                .unwrap()
                .unwrap();
            receiver.db.piece_store().put(&piece).await.unwrap();
        }
        receiver.db.piece_store().put_list(&list).await.unwrap();
        let opened = read_blob_bytes(
            receiver.db.piece_store(),
            BlobSource::Sealed(sealed),
            0,
            LARGE as u64,
        )
        .await
        .unwrap();
        assert!(opened == plain, "the receiver reads the plain bytes");
    })
    .unwrap();
}

#[test]
fn both_keys_of_two_concurrent_updates_are_kept_on_both_nodes() {
    workers::block_on(async {
        let (a, b) = (recording_node().await, recording_node().await);
        let doc_id = create(&a, &bytes(1)).await;
        let genesis = heads(&a, &doc_id).await;
        for head in &genesis {
            receive(&a, &b, &doc_id, head).await;
        }
        update(&a, &doc_id, &bytes(2)).await;
        update(&b, &doc_id, &bytes(3)).await;
        let (from_a, from_b) = (seal(&a, &doc_id).await, seal(&b, &doc_id).await);
        assert_ne!(from_a, from_b);

        // Loaded before either merge, so each side sends only its own update.
        let (a_heads, b_heads) = (heads(&a, &doc_id).await, heads(&b, &doc_id).await);
        for head in a_heads.iter().filter(|head| !genesis.contains(head)) {
            receive(&a, &b, &doc_id, head).await;
        }
        for head in b_heads.iter().filter(|head| !genesis.contains(head)) {
            receive(&b, &a, &doc_id, head).await;
        }

        for node in [&a, &b] {
            assert!(key(node, from_a).await.is_some(), "a's key is kept");
            assert!(key(node, from_b).await.is_some(), "b's key is kept");
        }
        assert_eq!(seal(&a, &doc_id).await, seal(&b, &doc_id).await);
    })
    .unwrap();
}

/// Copies the value's pieces and list as a fetch for `doc_id` stores them.
async fn fetch(from: &Node, to: &Node, doc_id: &DocID, root: defra_core::ListRoot) {
    let doc_id = doc_id.to_string();
    let (from, to) = (from.db.piece_store(), to.db.piece_store());
    let list = from.require_list(root).await.unwrap();
    to.put_list_for(&doc_id, &list).await.unwrap();
    for entry in list.entries() {
        let piece = from.get(entry.hash()).await.unwrap().unwrap();
        to.put_piece_for(&doc_id, root, entry.hash(), &piece)
            .await
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.keeps")]
fn a_receiver_keeps_the_pieces_it_fetched_until_the_document_is_purged() {
    workers::block_on(async {
        let (writer, receiver) = (recording_node().await, recording_node().await);
        let anyone = RequestContext::ambient();
        let doc_id = create(&writer, &bytes(4)).await;
        for head in heads(&writer, &doc_id).await {
            receive(&writer, &receiver, &doc_id, &head).await;
        }
        let sealed = seal(&receiver, &doc_id).await;
        fetch(&writer, &receiver, &doc_id, sealed.root).await;

        assert_eq!(
            receiver.db.sweep_pieces_as(&anyone).await.unwrap().removed,
            0
        );
        let opened = read_blob_bytes(
            receiver.db.piece_store(),
            BlobSource::Sealed(sealed),
            0,
            LARGE as u64,
        )
        .await
        .unwrap();
        assert!(opened == bytes(4));

        let list = receiver
            .db
            .piece_store()
            .require_list(sealed.root)
            .await
            .unwrap();
        receiver
            .db
            .purge_by_doc_ids_as(&anyone, "Recording", std::slice::from_ref(&doc_id))
            .await
            .unwrap();
        let swept = receiver.db.sweep_pieces_as(&anyone).await.unwrap();
        assert_eq!(swept.removed, list.len() as u64 + 1);
        assert!(key(&receiver, sealed).await.is_none(), "its key goes too");
    })
    .unwrap();
}
