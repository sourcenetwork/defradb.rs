use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use crypto::{Key, PrivateKey};
use db::{AutoCommitMutator, DB};
use defra_core::encryption::EncryptionConfig;
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::{Block, RequestContext};
use document::Document;
use p2p::access::{BlockClass, BlockClassifier};
use query::DocMutator;
use storage::RegolithStore;

use crate::read_gate::DbBlockClassifier;

fn context(encrypted: bool) -> RequestContext {
    let key = crypto::generate_ed25519().unwrap();
    let public = key.public_key();
    RequestContext::default()
        .with_signing(Some(SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: key.raw_owned(),
            public_key_bytes: public.raw_owned(),
            public_key_hex: hex::encode(public.raw()),
            remote_signer: None,
            signing_authorization: None,
        }))
        .with_encryption(encrypted.then(|| EncryptionConfig {
            encrypt_doc: false,
            encrypt_fields: vec!["name".into()],
        }))
}

async fn check_committed(
    db: &Arc<DB<RegolithStore>>,
    bytes: &[u8],
    collection_block: Option<&[u8]>,
    doc_id: &str,
    local: bool,
    encrypted: bool,
) {
    let store = DefraBlockstore::new(db.store().clone(), false);
    let root = Block::from_dag_cbor(bytes).unwrap();
    let mut blocks = Vec::new();
    for link in root.links.as_deref().unwrap_or_default() {
        let bytes = store.get(&link.link).await.unwrap().unwrap();
        blocks.push(Block::from_dag_cbor(&bytes).unwrap());
    }
    blocks.push(root);
    if let Some(bytes) = collection_block {
        blocks.push(Block::from_dag_cbor(bytes).unwrap());
    }
    let classifier = DbBlockClassifier::new(db.clone());
    let mut signatures = 0;
    let mut encryption = 0;
    for block in blocks {
        signatures += usize::from(block.signature.is_some());
        encryption += usize::from(block.encryption.is_some());
        for cid in block.signature.into_iter().chain(block.encryption) {
            let bytes = store.get(&cid).await.unwrap().unwrap();
            match classifier.classify(&cid, &bytes).await {
                BlockClass::Local if local => {}
                BlockClass::Data(meta) if !local => {
                    assert!(meta.doc_ids.iter().any(|owner| owner == doc_id));
                }
                class => panic!("incorrect auxiliary classification: {class:?}"),
            }
        }
    }
    assert!(
        signatures > 0,
        "the real write must have produced signatures"
    );
    assert_eq!(encryption > 0, encrypted);
}

async fn writes(local: bool, encrypted: bool, branchable: bool) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let sdl = format!(
        "type User {} {} {{ name: String frozen: String @immutable }}",
        if local { "@local" } else { "" },
        if branchable { "@branchable" } else { "" },
    );
    db.add_collection(&RequestContext::default(), &sdl)
        .await
        .unwrap();
    let schema = db.get_collection("User").unwrap().unwrap().schema_arc();
    let mut doc = Document::new(schema.clone());
    doc.set("name", "before").unwrap();
    doc.set("frozen", "fixed").unwrap();
    let context = context(encrypted);
    let mutator = AutoCommitMutator::new(db.clone());
    let prepared = mutator
        .prepare_write_as(&context, "User", doc, None)
        .await
        .unwrap();
    let created = mutator.create_as(&context, "User", prepared).await.unwrap();
    let doc_id = created.doc_id.to_string();
    check_committed(
        &db,
        created.commit_block.as_deref().unwrap(),
        created.broadcast_block.as_deref(),
        &doc_id,
        local,
        encrypted,
    )
    .await;
    let mut update = Document::new(schema);
    update.set_id(created.doc_id.clone());
    update.set("name", "after").unwrap();
    let updated = mutator
        .update_as(
            &context,
            "User",
            update,
            ["name".to_owned()].into_iter().collect(),
        )
        .await
        .unwrap();
    check_committed(
        &db,
        updated.commit_block.as_deref().unwrap(),
        updated.broadcast_block.as_deref(),
        &doc_id,
        local,
        encrypted,
    )
    .await;
    let deleted = mutator
        .delete_as(&context, "User", &created.doc_id)
        .await
        .unwrap();
    check_committed(
        &db,
        deleted.commit_block.as_deref().unwrap(),
        deleted.broadcast_block.as_deref(),
        &doc_id,
        local,
        false,
    )
    .await;
}

#[nuclei::test]
async fn locally_written_signatures_keep_the_local_collection_private() {
    writes(true, false, false).await;
}

#[nuclei::test]
async fn local_signed_encrypted_branchable_writes_classify_every_auxiliary_block() {
    writes(true, true, true).await;
}

#[nuclei::test]
async fn shared_signed_encrypted_branchable_writes_retain_document_attribution() {
    writes(false, true, true).await;
}
