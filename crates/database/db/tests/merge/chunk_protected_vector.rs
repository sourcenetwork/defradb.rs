//! A later vector-only update of a chunk is an update of its protected parent.

use std::sync::Arc;

use crypto::{Key as _, PrivateKey as _};
use db::collection::Collection;
use db::merge::acp_merge_handler::AcpCompositeMergeHook;
use defra_core::merge::MergeOutcome;
use defra_core::signing::{SigningConfig, SigningKeyType};
use document::{DocID, Document, NormalValue};
use identity::Did;

use super::chunk_update_journal::{create_chunk, merge_outcome_in, node_with_sdl, Node, BODY};

const SDL: &str = r#"type Article @policy(id: "chunk-policy", resource: "articles") {
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://127.0.0.1:9")
}"#;

fn signing() -> (SigningConfig, Did) {
    let key = crypto::generate_ed25519().unwrap();
    let public = key.public_key();
    let did = Did::new(public.did().unwrap()).unwrap();
    let config = SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw().to_vec(),
        public_key_bytes: public.raw_owned(),
        public_key_hex: hex::encode(public.raw()),
        remote_signer: None,
        signing_authorization: None,
    };
    (config, did)
}

fn protect(node: &Node) {
    let hook = Arc::new(AcpCompositeMergeHook::new(None));
    hook.set_document_acp(node.acp.clone());
    node.handler.set_composite_merge_hook(hook);
}

async fn signed_vector_update(
    author: &Node,
    collection: &Collection,
    id: &DocID,
    short_id: u64,
    vector: [f64; 2],
    signing: &SigningConfig,
) -> cid::Cid {
    let mut doc = Document::new(collection.schema_arc());
    doc.set_id(id.clone());
    doc.set("body_v", NormalValue::Float64Array(vector.to_vec()))
        .unwrap();
    let modified: rapidhash::RapidHashSet<String> = ["body_v".to_string()].into_iter().collect();
    let txn = author.db.new_txn(false).await.unwrap();
    let update = db::block::builder::write_document_blocks(
        &txn.blockstore().unwrap(),
        &txn.headstore().unwrap(),
        &doc,
        collection.schema(),
        db::block::builder::DocRef::new(collection.resolved_root_id(), short_id),
        Some(&modified),
        None,
        Some(signing),
        None,
    )
    .await
    .unwrap();
    db::docid::map::set_block_doc_id_mapping(
        &txn.systemstore().unwrap(),
        &update.cid.to_string(),
        &doc.id().unwrap().to_string(),
    )
    .await
    .unwrap();
    txn.force_commit().await.unwrap();
    update.cid
}

async fn vector_of(node: &Node, id: &DocID) -> Option<Vec<f64>> {
    let txn = node.db.new_txn(true).await.unwrap();
    let chunk = node
        .chunks()
        .get_by_doc_id(&txn.datastore().unwrap(), &txn.systemstore().unwrap(), id)
        .await
        .unwrap()?;
    txn.force_discard().unwrap();
    match chunk.get("body_v") {
        Some(NormalValue::Float64Array(vector)) => Some(vector.clone()),
        Some(NormalValue::Float32Array(vector)) => {
            Some(vector.iter().map(|value| f64::from(*value)).collect())
        }
        _ => None,
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected")]
fn a_vector_only_peer_update_needs_the_parent_update_permission() {
    workers::block_on(async {
        let (owner_signing, owner_did) = signing();
        let (stranger_signing, stranger_did) = signing();
        let author = node_with_sdl(SDL).await;
        let peer = node_with_sdl(SDL).await;
        protect(&peer);

        let created = peer
            .run(
                r#"mutation { add_Article(input: { body: "" }) { _docID } }"#,
                Some(owner_did.clone()),
            )
            .await;
        let parent = created["add_Article"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        peer.acp
            .register_doc_object(&owner_did, "chunk-policy", "articles", &parent, &[])
            .await
            .unwrap();
        let (_, short_id, chunk) = create_chunk(&author, &parent, BODY, Some(&owner_signing)).await;
        let chunk_id = chunk.doc_id.clone();
        let chunks = author.chunks();
        let outcome = merge_outcome_in(
            &author,
            &peer,
            &chunk.cid,
            &chunk_id,
            author.chunks().collection_id(),
        )
        .await
        .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");

        let id = DocID::from_string(&chunk_id).unwrap();
        let owner_update =
            signed_vector_update(&author, &chunks, &id, short_id, [1.0, 0.0], &owner_signing).await;
        let outcome = merge_outcome_in(
            &author,
            &peer,
            &owner_update,
            &chunk_id,
            author.chunks().collection_id(),
        )
        .await
        .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
        assert_eq!(vector_of(&peer, &id).await, Some(vec![1.0, 0.0]));

        let stranger_update = signed_vector_update(
            &author,
            &chunks,
            &id,
            short_id,
            [0.0, 1.0],
            &stranger_signing,
        )
        .await;
        let refused = merge_outcome_in(
            &author,
            &peer,
            &stranger_update,
            &chunk_id,
            author.chunks().collection_id(),
        )
        .await
        .unwrap();
        let MergeOutcome::Rejected { reason } = refused else {
            panic!("expected a rejection, got {refused:?}");
        };
        assert!(
            reason.contains("its signer may not update its parent")
                && reason.contains(stranger_did.as_str()),
            "{reason}"
        );
        assert_eq!(vector_of(&peer, &id).await, Some(vec![1.0, 0.0]));
    })
    .unwrap()
}
