//! Purge by DocID (`defra.purge`): what the purge leaves in the block
//! store and the ownership records, which the scenario suite cannot see.

use crate::common::competing_store::{namespaced, CompetingStore};
use crate::common::schema::parsed;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use cid::Cid;
use crypto::{Key, PrivateKey};
use db::{AutoCommitMutator, DB};
use defra_core::signing::{SigningConfig, SigningKeyType};
use document::{DocID, Document, NormalValue};
use query::txn::TransactionRegistry;
use query::DocMutator;
use rapidhash::RapidHashSet;
use schema::CollectionVersion;
use storage::keys::doc_id_index::BlockCIDToDocIDKey;
use storage::namespace::Namespace;
use storage::RegolithStore;

const USERS_SDL: &str = "type Users { name: String age: Int }";

fn users_schema() -> CollectionVersion {
    parsed(USERS_SDL)
}

async fn create(db: &Arc<DB>, name: &str, age: i64) -> DocID {
    let mut doc = Document::new(users_schema());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();
    AutoCommitMutator::new(db.clone())
        .create("Users", doc)
        .await
        .unwrap()
        .doc_id
}

fn signing() -> defra_core::RequestContext {
    let key = crypto::generate_ed25519().unwrap();
    let public_key = key.public_key();
    defra_core::RequestContext::ambient().with_signing(Some(SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw_owned(),
        public_key_bytes: public_key.raw_owned(),
        public_key_hex: hex::encode(public_key.raw()),
        remote_signer: None,
        signing_authorization: None,
    }))
}

async fn create_signed(
    db: &Arc<DB>,
    context: &defra_core::RequestContext,
    name: &str,
    age: i64,
) -> DocID {
    let mut doc = Document::new(users_schema());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();
    AutoCommitMutator::new(db.clone())
        .create_as(context, "Users", doc)
        .await
        .unwrap()
        .doc_id
}

async fn set_age(db: &Arc<DB>, doc_id: &DocID, age: i64) {
    let mut doc = Document::new(users_schema());
    doc.set_id(doc_id.clone());
    doc.set("age", NormalValue::Int(age)).unwrap();
    AutoCommitMutator::new(db.clone())
        .update("Users", doc, ["age".to_string()].into_iter().collect())
        .await
        .unwrap();
}

/// Every block the document's heads reach, older versions included:
/// composites, field blocks and the encryption blocks they name.
async fn history(db: &Arc<DB>, doc_id: &DocID) -> RapidHashSet<Cid> {
    let txn = db.new_txn(true).await.unwrap();
    let doc_ref = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id.to_string())
        .await
        .unwrap()
        .expect("document is stored");
    let heads = db::block::heads::document::load(&txn.headstore().unwrap(), doc_ref.doc_short_id)
        .await
        .unwrap();
    let blockstore = txn.blockstore().unwrap();
    let mut stack = db::block::heads::document::live_cids(&heads);
    let mut blocks = RapidHashSet::default();
    while let Some(cid) = stack.pop() {
        if !blocks.insert(cid) {
            continue;
        }
        let bytes = blockstore.get(&cid.to_bytes()).await.unwrap().unwrap();
        let block = defra_core::Block::from_dag_cbor(&bytes).unwrap();
        stack.extend(block.all_links());
        stack.extend(block.encryption);
    }
    drop(blockstore);
    let _ = txn.discard();
    blocks
}

async fn held(db: &Arc<DB>, cid: &Cid) -> bool {
    let txn = db.new_txn(true).await.unwrap();
    let held = txn
        .blockstore()
        .unwrap()
        .get(&cid.to_bytes())
        .await
        .unwrap()
        .is_some();
    let _ = txn.discard();
    held
}

async fn owners(db: &Arc<DB>, cid: &Cid) -> Vec<String> {
    let txn = db.new_txn(true).await.unwrap();
    let owners =
        db::docid::map::get_doc_ids_for_block(&txn.systemstore().unwrap(), &cid.to_string())
            .await
            .unwrap();
    let _ = txn.discard();
    owners
}

async fn users() -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();
    db
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn purge_deletes_history_and_keeps_a_block_another_document_owns() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        set_age(&db, &alice, 41).await;
        let carol = create(&db, "Alice", 7).await;
        let alice_blocks = history(&db, &alice).await;
        let carol_blocks = history(&db, &carol).await;
        assert_eq!(alice_blocks.len(), 5, "two composites, three field blocks");
        let shared: Vec<Cid> = alice_blocks.intersection(&carol_blocks).copied().collect();
        assert_eq!(shared.len(), 1, "the name block is shared");

        let purged = db
            .purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        assert_eq!(purged, 1);
        for cid in alice_blocks.difference(&carol_blocks) {
            assert!(!held(&db, cid).await, "{cid} only Alice owned");
        }
        for cid in &carol_blocks {
            assert!(held(&db, cid).await, "{cid} is Carol's");
        }
        assert_eq!(owners(&db, &shared[0]).await, vec![carol.to_string()]);

        db.purge_by_doc_ids("Users", std::slice::from_ref(&carol), None)
            .await
            .unwrap();
        assert!(!held(&db, &shared[0]).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn purge_drops_a_purged_document_from_a_shared_signature() {
    workers::block_on(async {
        let db = users().await;
        let context = signing();
        let alice = create_signed(&db, &context, "Alice", 40).await;
        let carol = create_signed(&db, &context, "Alice", 7).await;
        let shared: Vec<Cid> = history(&db, &alice)
            .await
            .intersection(&history(&db, &carol).await)
            .copied()
            .collect();
        assert_eq!(shared.len(), 1, "the name block is shared");
        let txn = db.new_txn(true).await.unwrap();
        let bytes = txn
            .blockstore()
            .unwrap()
            .get(&shared[0].to_bytes())
            .await
            .unwrap()
            .expect("the shared field block is stored");
        let signature = defra_core::Block::from_dag_cbor(&bytes)
            .unwrap()
            .signature
            .expect("signed writes carry signatures");
        let _ = txn.discard();
        let before = owners(&db, &signature).await;
        assert!(before.contains(&alice.to_string()));
        assert!(before.contains(&carol.to_string()));

        db.purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        assert_eq!(owners(&db, &signature).await, vec![carol.to_string()]);
        assert!(
            held(&db, &signature).await,
            "Carol still needs the signature"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn purging_every_owner_together_deletes_the_shared_block() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        set_age(&db, &alice, 41).await;
        let carol = create(&db, "Alice", 7).await;
        let blocks: RapidHashSet<Cid> = history(&db, &alice)
            .await
            .union(&history(&db, &carol).await)
            .copied()
            .collect();

        let purged = db
            .purge_by_doc_ids("Users", &[alice, carol], None)
            .await
            .unwrap();

        assert_eq!(purged, 2);
        for cid in &blocks {
            assert!(
                !held(&db, cid).await,
                "{cid} was owned only by purged documents"
            );
        }
    })
    .unwrap()
}

/// The keys under `prefix` in the systemstore.
async fn system_keys(db: &Arc<DB>, prefix: String) -> Vec<Vec<u8>> {
    let txn = db.new_txn(true).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    let mut iter = systemstore
        .iterator(storage::corekv::IterOptions::new().with_prefix(prefix.into_bytes()))
        .await
        .unwrap();
    let mut keys = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        keys.push(pair.key.to_vec());
    }
    iter.close().await.unwrap();
    keys
}

/// A document's related-document history: its log entries and once keys.
async fn related_history(db: &Arc<DB>, doc_id: &DocID) -> Vec<Vec<u8>> {
    let txn = db.new_txn(true).await.unwrap();
    let short = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &doc_id.to_string())
        .await
        .unwrap()
        .unwrap()
        .doc_short_id;
    drop(txn);
    let mut keys = system_keys(db, format!("/arrival/history/doc/{short:016x}/")).await;
    keys.extend(system_keys(db, format!("/arrival/history/once/{short:016x}/")).await);
    keys
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn purge_drops_the_related_document_history() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        set_age(&db, &alice, 41).await;
        let carol = create(&db, "Carol", 7).await;
        let txn = db.new_txn(true).await.unwrap();
        let short = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &alice.to_string())
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        drop(txn);
        assert_eq!(related_history(&db, &alice).await.len(), 4);
        let kept = related_history(&db, &carol).await;
        assert!(!kept.is_empty());

        db.purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        assert_eq!(
            system_keys(&db, format!("/arrival/history/doc/{short:016x}/")).await,
            Vec::<Vec<u8>>::new(),
            "purge left history entries behind"
        );
        assert_eq!(related_history(&db, &carol).await, kept);
    })
    .unwrap()
}

/// A truncate of the whole collection drops each document's related-document
/// history too.
#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn truncate_drops_the_related_document_history() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        set_age(&db, &alice, 41).await;
        let txn = db.new_txn(true).await.unwrap();
        let short = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), &alice.to_string())
            .await
            .unwrap()
            .unwrap()
            .doc_short_id;
        drop(txn);
        assert_eq!(related_history(&db, &alice).await.len(), 4);

        db.truncate_collection_as(&defra_core::RequestContext::ambient(), "Users", None)
            .await
            .unwrap();

        assert_eq!(
            system_keys(&db, format!("/arrival/history/doc/{short:016x}/")).await,
            Vec::<Vec<u8>>::new(),
            "truncate left history entries behind"
        );
    })
    .unwrap()
}

/// The purged DocID stops resolving, and no block still names it as an
/// owner; the other document sharing a block keeps its mapping.
#[test]
#[mantra_macros::req_test("defra.purge.mappings")]
fn purge_drops_the_doc_id_mappings_and_owner_edges() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        let carol = create(&db, "Alice", 7).await;
        let blocks = history(&db, &alice).await;

        db.purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        for cid in &blocks {
            assert!(
                !owners(&db, cid).await.contains(&alice.to_string()),
                "{cid} still names the purged document"
            );
        }
        let txn = db.new_txn(true).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        assert!(
            db::docid::map::get_doc_ref(&systemstore, &alice.to_string())
                .await
                .unwrap()
                .is_none(),
            "the purged DocID no longer resolves"
        );
        assert!(
            db::docid::map::get_doc_ref(&systemstore, &carol.to_string())
                .await
                .unwrap()
                .is_some()
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.purge.count")]
fn the_count_names_each_stored_document_once() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        let bob = create(&db, "Bob", 50).await;

        let purged = db
            .purge_by_doc_ids("Users", &[alice.clone(), bob, alice.clone()], None)
            .await
            .unwrap();
        assert_eq!(purged, 2);

        let again = db.purge_by_doc_ids("Users", &[alice], None).await.unwrap();
        assert_eq!(again, 0, "a DocID that names nothing is skipped");
    })
    .unwrap()
}

async fn competing() -> (Arc<DB>, CompetingStore) {
    let (store, control) = CompetingStore::over(Arc::new(RegolithStore::in_memory().unwrap()));
    let db = Arc::new(DB::new(store).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();
    (db, control)
}

#[test]
#[mantra_macros::req_test("defra.purge.no_conflict")]
fn a_sync_storing_a_walked_block_again_does_not_fail_the_purge() {
    workers::block_on(async {
        let (db, control) = competing().await;
        let alice = create(&db, "Alice", 40).await;
        let blocks = history(&db, &alice).await;
        let target = *blocks.iter().next().unwrap();
        let bytes = {
            let txn = db.new_txn(true).await.unwrap();
            let bytes = txn
                .blockstore()
                .unwrap()
                .get(&target.to_bytes())
                .await
                .unwrap()
                .unwrap();
            let _ = txn.discard();
            bytes.to_vec()
        };
        control.write.store(Some((
            namespaced(Namespace::Blockstore, &target.to_bytes()),
            bytes,
        )));
        control.owed.store(1, Ordering::SeqCst);
        control.attempts.store(0, Ordering::SeqCst);

        let purged = db
            .purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        assert_eq!(purged, 1);
        for cid in &blocks {
            assert!(!held(&db, cid).await, "{cid} was Alice's alone");
        }
    })
    .unwrap()
}

/// A merge that adopts a stored field block writes only an owner edge. The
/// purge's owner scan is validated, so the attempt that decided on the old
/// owners conflicts, and the re-run keeps the block.
#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn a_block_a_merge_adopts_during_the_purge_is_kept() {
    workers::block_on(async {
        let (db, control) = competing().await;
        let alice = create(&db, "Alice", 40).await;
        let blocks = history(&db, &alice).await;
        let adopted = *blocks.iter().next().unwrap();
        let newcomer = "bae-0000000000000000000000000000000000000000000000000000000000000000";
        control.write.store(Some((
            namespaced(
                Namespace::Systemstore,
                &BlockCIDToDocIDKey::bytes_for(&adopted.to_string(), newcomer),
            ),
            newcomer.as_bytes().to_vec(),
        )));
        control.owed.store(1, Ordering::SeqCst);
        control.attempts.store(0, Ordering::SeqCst);

        let purged = db
            .purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
            .await
            .unwrap();

        assert_eq!(purged, 1);
        assert_eq!(
            control.attempts.load(Ordering::SeqCst),
            2,
            "the first attempt conflicted"
        );
        assert!(held(&db, &adopted).await, "the adopted block is kept");
        assert_eq!(owners(&db, &adopted).await, vec![newcomer.to_string()]);
    })
    .unwrap()
}

async fn branchable_users() -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(
        &defra_core::RequestContext::ambient(),
        "type Users @branchable { name: String age: Int }",
    )
    .await
    .unwrap();
    db
}

/// The document composites the branchable collection's DAG links, from its
/// heads back through every collection block.
async fn collection_linked(db: &Arc<DB>) -> RapidHashSet<Cid> {
    let collection = db.get_collection("Users").unwrap().unwrap();
    let txn = db.new_txn(true).await.unwrap();
    let heads = db::block::heads::live_collection_heads(
        &txn.headstore().unwrap(),
        collection.resolved_root_id(),
    )
    .await
    .unwrap()
    .live;
    let blockstore = txn.blockstore().unwrap();
    let mut stack = heads;
    let mut seen = RapidHashSet::default();
    let mut linked = RapidHashSet::default();
    while let Some(cid) = stack.pop() {
        if !seen.insert(cid) {
            continue;
        }
        let bytes = blockstore.get(&cid.to_bytes()).await.unwrap().unwrap();
        let block = defra_core::Block::from_dag_cbor(&bytes).unwrap();
        linked.extend(block.links.iter().flatten().map(|link| link.link));
        stack.extend(block.heads.iter().flatten().copied());
    }
    drop(blockstore);
    let _ = txn.discard();
    linked
}

/// A branchable collection's DAG links every version of its documents, so a
/// purge there keeps the document's whole history and only drops its owner
/// edges: `_commits` of the collection stays whole and a peer syncing it
/// finds every block. A filtered truncate purges its matches the same way.
#[test]
#[mantra_macros::req_test("defra.purge.history")]
#[mantra_macros::req_test("defra.collection.truncate.filter_branchable")]
fn purge_keeps_a_branchable_collections_history() {
    workers::block_on(async {
        for mode in ["purge", "purge in a transaction", "filtered truncate"] {
            let db = branchable_users().await;
            let alice = create(&db, "Alice", 40).await;
            set_age(&db, &alice, 41).await;
            let blocks = history(&db, &alice).await;
            let linked = collection_linked(&db).await;
            assert_eq!(linked.len(), 2, "one collection block per version");
            assert!(linked.is_subset(&blocks));

            let purged = match mode {
                "purge" => db
                    .purge_by_doc_ids("Users", std::slice::from_ref(&alice), None)
                    .await
                    .map(Some)
                    .unwrap(),
                "filtered truncate" => {
                    let mut conditions = serde_json::Map::new();
                    conditions.insert("name".into(), serde_json::json!({ "_eq": "Alice" }));
                    db.truncate_collection_as(
                        &defra_core::RequestContext::ambient(),
                        "Users",
                        Some(&query::documents::Filter::Conditions(conditions)),
                    )
                    .await
                    .unwrap();
                    let txn = db.new_txn(true).await.unwrap();
                    assert!(
                        db::docid::map::get_doc_ref(
                            &txn.systemstore().unwrap(),
                            &alice.to_string()
                        )
                        .await
                        .unwrap()
                        .is_none(),
                        "the truncated document no longer resolves ({mode})"
                    );
                    None
                }
                _ => {
                    let registry = db::txn::registry::DbTransactionRegistry::new(db.clone());
                    let handle = registry.begin(false).await.unwrap();
                    let context = defra_core::RequestContext::default()
                        .with_txn(Some(handle.as_str().parse().unwrap()));
                    let purged = registry
                        .purge_by_doc_ids_as(&context, "Users", std::slice::from_ref(&alice))
                        .await
                        .unwrap();
                    registry.commit(&handle).await.unwrap();
                    Some(purged)
                }
            };

            if let Some(purged) = purged {
                assert_eq!(purged, 1);
            }
            for cid in &blocks {
                assert!(
                    held(&db, cid).await,
                    "{cid} is linked by the collection DAG ({mode})"
                );
                assert!(
                    owners(&db, cid).await.is_empty(),
                    "{cid} no longer names Alice"
                );
            }
            assert_eq!(collection_linked(&db).await, linked);
        }
    })
    .unwrap()
}

/// A truncate's chunks run as engine-retried attempts: a merge adopting a
/// block the chunk's owner scan decided on conflicts with the first attempt,
/// the chunk runs again, and the truncate completes with the block kept.
#[test]
#[mantra_macros::req_test("defra.purge.no_conflict")]
fn a_truncate_chunk_reruns_after_a_conflicting_owner_write() {
    workers::block_on(async {
        for filtered in [true, false] {
            let (db, control) = competing().await;
            let alice = create(&db, "Alice", 40).await;
            let adopted = *history(&db, &alice).await.iter().next().unwrap();
            let newcomer = "bae-0000000000000000000000000000000000000000000000000000000000000000";
            control.write.store(Some((
                namespaced(
                    Namespace::Systemstore,
                    &BlockCIDToDocIDKey::bytes_for(&adopted.to_string(), newcomer),
                ),
                newcomer.as_bytes().to_vec(),
            )));
            control.owed.store(1, Ordering::SeqCst);
            control.attempts.store(0, Ordering::SeqCst);

            let filter = filtered.then(|| {
                let mut conditions = serde_json::Map::new();
                conditions.insert("name".into(), serde_json::json!({ "_eq": "Alice" }));
                query::documents::Filter::Conditions(conditions)
            });
            db.truncate_collection_as(
                &defra_core::RequestContext::ambient(),
                "Users",
                filter.as_ref(),
            )
            .await
            .unwrap();

            assert!(
                control.attempts.load(Ordering::SeqCst) >= 2,
                "the chunk ran as retried attempts and re-ran (filtered {filtered})"
            );
            assert!(
                held(&db, &adopted).await,
                "the adopted block is kept (filtered {filtered})"
            );
            assert_eq!(owners(&db, &adopted).await, vec![newcomer.to_string()]);
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.purge.history")]
fn a_block_adopted_before_the_metadata_sweep_commits_is_kept() {
    workers::block_on(async {
        let db = users().await;
        let alice = create(&db, "Alice", 40).await;
        let bob = create(&db, "Bob", 20).await;
        let adopted = *history(&db, &alice).await.iter().next().unwrap();
        let release = db.new_txn(false).await.unwrap();
        db::docid::map::delete_block_doc_id_mapping(
            &release.systemstore().unwrap(),
            &adopted.to_string(),
            &alice.to_string(),
        )
        .await
        .unwrap();
        release.commit().await.unwrap();

        let sweep = db.new_txn(false).await.unwrap();
        db::block::cleanup::delete_unowned_dag(
            &sweep.blockstore().unwrap(),
            &sweep.systemstore().unwrap(),
            &[adopted],
        )
        .await
        .unwrap();
        let merge = db.new_txn(false).await.unwrap();
        db::docid::map::set_block_doc_id_mapping(
            &merge.systemstore().unwrap(),
            &adopted.to_string(),
            &bob.to_string(),
        )
        .await
        .unwrap();
        merge.commit().await.unwrap();
        let conflict = sweep.commit().await.unwrap_err();
        assert!(
            conflict.is_txn_conflict(),
            "validated ownership refuses the stale cleanup: {conflict}"
        );

        let sweep = db.new_txn(false).await.unwrap();
        db::block::cleanup::delete_unowned_dag(
            &sweep.blockstore().unwrap(),
            &sweep.systemstore().unwrap(),
            &[adopted],
        )
        .await
        .unwrap();
        sweep.commit().await.unwrap();
        assert!(
            held(&db, &adopted).await,
            "the concurrently adopted block survives metadata cleanup"
        );
        assert_eq!(owners(&db, &adopted).await, vec![bob.to_string()]);
    })
    .unwrap();
}
