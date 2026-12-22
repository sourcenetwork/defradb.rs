use acp::DocumentPermission;
use db::block::compaction::{checkpoint_digest, CheckpointStore, SliceLimits};
use defra_node::checkpoint::{VeraCheckpointAuthority, VeraCheckpointVerifier};
use vera::checkpoint::{BlsSigner, CheckpointPublisher, ProofClient, VeraClient};

use super::{actor::Actor, peer::Peer, wait::eventually};

#[tokio::test]
async fn protected_checkpoint_recovery_follows_vera_revocations_without_changing_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let owner = Actor::new(91);
    let reader = Actor::new(92);
    let home = dir.path().to_owned();
    let source_actor = owner.clone();
    let replica_actor = reader.clone();
    let (source, replica) = tokio::task::spawn_blocking(move || {
        workers::block_on(async {
            let source = Peer::start_serving(&home.join("source"), 9491, &source_actor).await;
            let replica = Peer::start_sharing(&home.join("replica"), &source, &replica_actor).await;
            (source, replica)
        })
        .unwrap()
    })
    .await
    .unwrap();
    let sdl = format!(
        r#"type Notes @policy(id: "{}", resource: "users") {{ title: String }}"#,
        source.policy
    );
    for peer in [&source, &replica] {
        peer.node.add_collection(&sdl).await.unwrap();
    }
    let docs = source
        .attempt(
            owner.signed(r#"mutation { add_Notes(input: {title: "before"}) { _docID } }"#),
            "add_Notes",
        )
        .await
        .unwrap();
    let [doc] = docs.as_slice() else {
        panic!("expected one created document");
    };
    eventually("Vera registers the document", || async {
        source.owner_of(doc).await == Some(owner.did.clone())
    })
    .await;

    let db = source.node.database();
    let initial = db::block::reader::read_latest_composite_block(db, doc)
        .await
        .unwrap()
        .cid;
    let docs = source
            .attempt(
                owner.signed(format!(
                    r#"mutation {{ update_Notes(docID: "{doc}", input: {{title: "after"}}) {{ _docID }} }}"#,
                )),
                "update_Notes",
            )
            .await
            .unwrap();
    assert_eq!(docs, std::slice::from_ref(doc));
    let cut = db::block::reader::read_latest_composite_block(db, doc)
        .await
        .unwrap()
        .cid;
    let snapshot = db
        .export_lww_checkpoint_snapshot("Notes", doc, cut)
        .await
        .unwrap()
        .encode()
        .unwrap();
    let limits = SliceLimits {
        blocks: 64,
        bytes: 64 * 1024,
    };
    let slice = db.inspect_compaction_slice(cut, &[], limits).await.unwrap();
    let rpc = format!("http://{}", source.rpc.unwrap());
    let trusted = source.node.embedded_vera_trust().unwrap();
    let trust = trusted.home.schedule().unwrap();
    let transport = source
        .node
        .embedded_vera()
        .unwrap()
        .transport(std::time::Duration::from_secs(30));
    let proof_client = ProofClient::with_transition(std::sync::Arc::new(transport), trust.clone());
    let client = VeraClient::new(&rpc);
    let signer = BlsSigner::random(trusted.chain_id).unwrap();
    client
        .native_register_namespace(&signer, "defra-checkpoints")
        .await
        .unwrap();
    let domain = b"defra-checkpoint-recovery";
    let digest = checkpoint_digest(domain, &cut, &[], &slice.history_root(&cut), &snapshot);
    let publisher = CheckpointPublisher::new("defra-checkpoints", signer.did().into());
    let verifier = VeraCheckpointVerifier::new(domain.to_vec(), publisher, trust, 1);
    let authority =
        VeraCheckpointAuthority::new(&verifier, &client, &proof_client, &signer, digest);
    let local = CheckpointStore::new(db, &verifier);
    local
        .certify(&authority, cut, &[], limits, snapshot)
        .await
        .unwrap();
    let doc_short = {
        let txn = db.new_txn(true).await.unwrap();
        db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc)
            .await
            .unwrap()
            .unwrap()
            .doc_short_id
    };
    local
        .activate_document_checkpoint(&cut, doc_short, limits)
        .await
        .unwrap();
    assert!(local.prune_compacted(doc_short, limits).await.unwrap() > 0);
    let (replacement, evidence) = db
        .compaction_checkpoint_for_block(&initial)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replacement, cut);

    let auth = source.node.with_identity(owner.did.clone());
    auth.add_dac_actor_relationship("Notes", doc, "reader", reader.did.as_str())
        .await
        .unwrap();
    eventually("the replica sees its grant", || async {
        matches!(
            replica
                .may(&reader.did, DocumentPermission::Read, doc)
                .await,
            Ok(true)
        )
    })
    .await;
    auth.delete_dac_actor_relationship("Notes", doc, "reader", reader.did.as_str())
        .await
        .unwrap();
    eventually("the replica sees its revocation", || async {
        matches!(
            replica
                .may(&reader.did, DocumentPermission::Read, doc)
                .await,
            Ok(false)
        )
    })
    .await;

    let replica_db = replica.node.database();
    let recovery = CheckpointStore::new(replica_db, &verifier);
    recovery
        .stage_car_checkpoint(
            &initial,
            &p2p::sync::car::CarCheckpoint {
                missing: initial,
                cut,
                evidence,
            },
        )
        .await
        .unwrap();
    let denied = recovery
        .restore_lww_checkpoint("Notes", doc, &initial, &cut)
        .await
        .unwrap_err();
    assert!(
        denied.to_string().contains("not readable by this replica"),
        "{denied}"
    );
    assert!(recovery.get(&cut).await.unwrap().is_none());

    auth.add_dac_actor_relationship("Notes", doc, "reader", reader.did.as_str())
        .await
        .unwrap();
    eventually("the new grant reaches the replica", || async {
        matches!(
            replica
                .may(&reader.did, DocumentPermission::Read, doc)
                .await,
            Ok(true)
        )
    })
    .await;
    recovery
        .recover_staged_lww("Notes", doc, &initial, &cut, limits, |cid, _| async move {
            let txn = db.new_txn(true).await?;
            txn.blockstore()?
                .get(&cid.to_bytes())
                .await?
                .ok_or_else(|| db::Error::Other(format!("source is missing checkpoint head {cid}")))
        })
        .await
        .unwrap();
    assert_eq!(
        replica
            .node
            .document_acp()
            .get_doc_owner(&source.policy, "users", doc)
            .await
            .unwrap(),
        Some(owner.did.clone())
    );
    let answer = replica
        .node
        .execute_request(
            defra_node::QueryRequest::new("{ Notes { title } }")
                .with_identity(Some(reader.did.clone())),
        )
        .await;
    assert!(answer.errors.is_empty(), "{:?}", answer.errors);
    assert_eq!(answer.data.unwrap()["Notes"][0]["title"], "after");
    replica.stop().await;
    source.stop().await;
}
