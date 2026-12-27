//! A commit held here whose value names the pieces root a peer asks for: the
//! nearest to the field's heads.

use std::sync::Arc;

use blockstore::Blockstore as _;
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use db::AutoCommitMutator;
use defra_core::block::Block;
use defra_core::encryption::EncryptionConfig;
use defra_core::{BlobValue, ListRoot, RequestContext};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;

use super::blob_pieces::Node;
use super::blob_sealed_merge::{bytes, recording_node, stored, update, SDL};
use crate::common::schema::parsed;

fn handler(node: &Node) -> DbMergeHandler {
    DbMergeHandler::new(Arc::clone(&node.db), Arc::clone(&node.blockstore))
}

fn audio_link(commit_block: &[u8]) -> Cid {
    Block::from_dag_cbor(commit_block)
        .unwrap()
        .links
        .unwrap()
        .into_iter()
        .find(|link| link.name == "audio")
        .expect("the composite links its audio field block")
        .link
}

fn root_of_block(block: &[u8]) -> ListRoot {
    let block = Block::from_dag_cbor(block).unwrap();
    let defra_core::CrdtDelta::Lww(delta) = block.delta else {
        panic!("the audio block is a field register");
    };
    BlobValue::from_cbor(&delta.data)
        .unwrap()
        .pieces_root()
        .unwrap()
}

async fn block_bytes(node: &Node, cid: &Cid) -> Vec<u8> {
    node.blockstore.get(cid).await.unwrap().unwrap().to_vec()
}

async fn create_clear(node: &Node, plain: &[u8]) -> (DocID, Cid, Vec<u8>) {
    let mut doc = Document::new(parsed(SDL));
    doc.set("title", NormalValue::String("talk".into()))
        .unwrap();
    doc.set(
        "audio",
        NormalValue::Blob(BlobValue::inline(plain.to_vec())),
    )
    .unwrap();
    let created = AutoCommitMutator::new(Arc::clone(&node.db))
        .create_as(&RequestContext::ambient(), "Recording", doc)
        .await
        .unwrap();
    let commit_block = created.commit_block.unwrap().to_vec();
    let audio = audio_link(&commit_block);
    (created.doc_id, audio, commit_block)
}

#[test]
fn the_current_value_names_its_commit() {
    workers::block_on(async {
        let node = recording_node().await;
        let (doc_id, audio, _) = create_clear(&node, &bytes(1)).await;
        let audio_bytes = block_bytes(&node, &audio).await;
        let root = root_of_block(&audio_bytes);
        let answer = handler(&node)
            .blob_commit(&doc_id.to_string(), root)
            .await
            .unwrap();
        assert_eq!(answer, Some(("audio".to_owned(), audio)));
    })
    .unwrap();
}

#[test]
fn an_older_value_names_its_own_commit() {
    workers::block_on(async {
        let node = recording_node().await;
        let (doc_id, first_audio, _) = create_clear(&node, &bytes(1)).await;
        let first = block_bytes(&node, &first_audio).await;
        let first_root = root_of_block(&first);
        update(&node, &doc_id, &bytes(2)).await;
        update(&node, &doc_id, &bytes(3)).await;

        let answer = handler(&node)
            .blob_commit(&doc_id.to_string(), first_root)
            .await
            .unwrap();
        assert_eq!(answer, Some(("audio".to_owned(), first_audio)));

        let latest = stored(&node, &doc_id).await;
        let Some(NormalValue::Blob(value)) = latest.get("audio") else {
            panic!("audio is a blob");
        };
        let latest_root = value.pieces_root().unwrap();
        let latest_commit = handler(&node)
            .blob_commit(&doc_id.to_string(), latest_root)
            .await
            .unwrap();
        assert!(latest_commit.is_some());
        assert_ne!(latest_commit, Some(("audio".to_owned(), first_audio)));
    })
    .unwrap();
}

#[test]
fn an_encrypted_value_names_its_commit() {
    workers::block_on(async {
        let node = recording_node().await;
        let mut doc = Document::new(parsed(SDL));
        doc.set("title", NormalValue::String("talk".into()))
            .unwrap();
        doc.set("audio", NormalValue::Blob(BlobValue::inline(bytes(4))))
            .unwrap();
        let context = RequestContext::default().with_encryption(Some(EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        }));
        let created = AutoCommitMutator::new(Arc::clone(&node.db))
            .create_as(&context, "Recording", doc)
            .await
            .unwrap();
        let commit_block = created.commit_block.unwrap().to_vec();
        let audio = audio_link(&commit_block);
        let value = opened(&node, audio).await;
        let root = value.pieces_root().unwrap();
        let answer = handler(&node)
            .blob_commit(&created.doc_id.to_string(), root)
            .await
            .unwrap();
        assert_eq!(answer, Some(("audio".to_owned(), audio)));
    })
    .unwrap();
}

async fn opened(node: &Node, audio: Cid) -> BlobValue {
    let data = block_bytes(node, &audio).await;
    let parsed = Block::from_dag_cbor(&data).unwrap();
    let enc = parsed.encryption.expect("the field block is encrypted");
    let held = block_bytes(node, &enc).await;
    let key = defra_core::Encryption::from_dag_cbor(&held).unwrap().key;
    let defra_core::CrdtDelta::Lww(delta) = parsed.delta else {
        panic!("the audio block is a field register");
    };
    let plain = crypto::encryption::aes::decrypt_aes(None, &delta.data, &key, &[]).unwrap();
    BlobValue::from_cbor(&plain).unwrap()
}

#[test]
fn a_root_the_field_never_had_names_none() {
    workers::block_on(async {
        let node = recording_node().await;
        let (doc_id, _, _) = create_clear(&node, &bytes(1)).await;
        let missing = handler(&node)
            .blob_commit(&doc_id.to_string(), ListRoot::of(b"never a list"))
            .await
            .unwrap();
        assert_eq!(missing, None, "a root the field never had");
        let unknown = handler(&node)
            .blob_commit("no-such-doc", ListRoot::of(b"never a list"))
            .await
            .unwrap();
        assert_eq!(unknown, None, "an unknown document");
    })
    .unwrap();
}
