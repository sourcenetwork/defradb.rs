use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
use db::block::compaction::{
    checkpoint_digest, history_root, CheckpointStore, CollectionTombstoneWatermark, SliceLimits,
};
use defra_node::{
    checkpoint::{VeraCheckpointAuthority, VeraCheckpointVerifier},
    EmbeddedVeraActor,
};
use vera::checkpoint::{BlsSigner, CheckpointPublisher, ProofClient, VeraClient};

#[test]
fn checkpoint_publication_returns_verified_evidence_on_retry() {
    workers::block_on(check_publication_retry()).unwrap();
}

async fn check_publication_retry() {
    let directory = tempfile::tempdir().unwrap();
    let (node, addr) = super::node_serving(
        directory.path(),
        EmbeddedVeraActor::Secp256k1Key(vec![42; 32].into()),
        Vec::new(),
    )
    .await;
    let node = edge::testing::edge()
        .spawn_pinned(move || edge::compat(publish_and_verify(node, format!("http://{addr}"))))
        .await
        .unwrap();
    node.shutdown().await.unwrap();
}

async fn publish_and_verify(node: defra_node::Node, rpc: String) -> defra_node::Node {
    let trust = node.embedded_vera_trust().unwrap().home.schedule().unwrap();
    let transport = node
        .embedded_vera()
        .unwrap()
        .transport(std::time::Duration::from_secs(30));
    let proof_client = ProofClient::with_transition(Arc::new(transport), trust.clone());
    let client = VeraClient::new(&rpc);
    let signer = BlsSigner::random(9403).unwrap();
    client
        .native_register_namespace(&signer, "checkpoints")
        .await
        .unwrap();

    let reply_dropped = Arc::new(AtomicBool::new(false));
    let edge = edge::testing::edge();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_url = format!("http://{}", listener.local_addr().unwrap());
    let forward = net::http::Client::builder(edge.clone())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap();
    let proxy = Router::new().route(
        "/",
        post({
            let reply_dropped = Arc::clone(&reply_dropped);
            move |Json(request): Json<serde_json::Value>| {
                let reply_dropped = Arc::clone(&reply_dropped);
                let rpc = rpc.clone();
                let forward = forward.clone();
                async move {
                    let response = forward
                        .post(rpc)
                        .json(&request)
                        .send()
                        .await
                        .unwrap()
                        .json::<serde_json::Value>()
                        .await
                        .unwrap();
                    if request["method"] == "vera_sendNativeTx"
                        && !response["result"].is_null()
                        && !reply_dropped.swap(true, Ordering::Relaxed)
                    {
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    Json(response).into_response()
                }
            }
        }),
    );
    let proxy_task = edge.spawn(defra_http::server::serve_router(
        listener,
        proxy,
        edge.clone(),
    ));
    let client = VeraClient::new(proxy_url);

    let publisher = CheckpointPublisher::new("checkpoints", signer.did().into());
    let digest = [42; 32];
    for _ in 0..2 {
        let evidence = publisher
            .publish(&client, &proof_client, &signer, &trust, 1, &digest)
            .await
            .unwrap();
        publisher.verify(&trust, 1, &digest, &evidence).unwrap();
        assert!(publisher.verify(&trust, 1, &[41; 32], &evidence).is_err());
        assert!(
            CheckpointPublisher::new("checkpoints", "did:key:other".into())
                .verify(&trust, 1, &digest, &evidence)
                .is_err()
        );
    }
    assert!(reply_dropped.load(Ordering::Relaxed));
    assert_eq!(signer.nonce(), 2);
    node.add_collection("type RetiredEntry { title: String }")
        .await
        .unwrap();
    let created = node
        .execute(r#"mutation { add_RetiredEntry(input: {title: "retire this"}) { _docID } }"#)
        .await;
    assert!(created.errors.is_empty(), "{:?}", created.errors);
    let id = created.data.unwrap()["add_RetiredEntry"][0]["_docID"]
        .as_str()
        .map(document::DocID::from_string)
        .unwrap()
        .unwrap();
    let db = node.database().as_ref();
    let original = db::block::reader::read_latest_composite_block(db, &id.to_string())
        .await
        .unwrap()
        .cid;
    let deleted = node
        .execute(&format!(
            r#"mutation {{ delete_RetiredEntry(docID: "{id}") {{ _docID }} }}"#
        ))
        .await;
    assert!(deleted.errors.is_empty(), "{:?}", deleted.errors);
    let limits = SliceLimits {
        blocks: 32,
        bytes: 64 * 1024,
    };
    let entry = db
        .prepare_finalized_tombstone("RetiredEntry", &id, &[original], limits)
        .await
        .unwrap();
    let cut = entry.deleted_head;
    let collection = db.get_collection("RetiredEntry").unwrap().unwrap();
    let watermark = CollectionTombstoneWatermark {
        collection_id: collection.collection_id().into(),
        epoch: 1,
        predecessor: None,
        tombstones: vec![entry],
    };
    let domain = b"embedded-vera-checkpoint-test";
    let digest = checkpoint_digest(
        domain,
        &cut,
        &[],
        &history_root([]),
        &watermark.encode().unwrap(),
    );
    let verifier = VeraCheckpointVerifier::new(domain.to_vec(), publisher, trust, 1);
    let authority =
        VeraCheckpointAuthority::new(&verifier, &client, &proof_client, &signer, digest);
    let mut next_epoch = watermark.clone();
    next_epoch.epoch += 1;
    assert!(authority
        .certify_collection_watermark(db, "RetiredEntry", cut, &next_epoch, limits)
        .await
        .is_err());
    let checkpoint = authority
        .certify_collection_watermark(db, "RetiredEntry", cut, &watermark, limits)
        .await
        .unwrap();
    let registry = CheckpointStore::new(node.database().as_ref(), verifier);
    assert_eq!(
        registry
            .install_collection_watermark(&watermark.collection_id, &checkpoint)
            .await
            .unwrap(),
        watermark,
    );

    proxy_task.abort();
    node
}
