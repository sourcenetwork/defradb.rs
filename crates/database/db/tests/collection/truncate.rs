use crate::common::competing_store::namespaced;
use crate::common::schema::parsed;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use cid::Cid;
use crypto::{Key as _, PrivateKey};
use db::{
    AutoCommitFetcher, AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry,
    LensedAutoCommitFetcher, DB,
};
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::{RequestContext, TxnId};
use document::{DocID, Document, NormalValue};
use query::documents::Filter;
use query::{DocFetcher, DocMutator, QueryExecutor, QueryRequest};
use schema::CollectionVersion;
use storage::corekv::{IterOptions, Key, RetryAttemptFuture};
use storage::keys::{BlockstoreKey, DatastoreSE, IndexDataStoreKey};
use storage::namespace::Namespace;
use storage::RegolithStore;

const USERS_SDL: &str =
    r#"type Users { name: String @index(name: "users_name", unique: true) age: Int }"#;

fn users_schema() -> CollectionVersion {
    parsed(USERS_SDL)
}

fn age_filter(age: i64) -> Filter {
    serde_json::json!({"age": {"_eq": age}}).into()
}

async fn create_user(mutator: &AutoCommitMutator, name: &str, age: i64) -> DocID {
    let mut doc = Document::new(users_schema());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();
    mutator.create("Users", doc).await.unwrap().doc_id
}

fn signing() -> RequestContext {
    let key = crypto::generate_ed25519().unwrap();
    let public_key = key.public_key();
    RequestContext::ambient().with_signing(Some(SigningConfig {
        key_type: SigningKeyType::Ed25519,
        private_key_bytes: key.raw_owned(),
        public_key_bytes: public_key.raw_owned(),
        public_key_hex: hex::encode(public_key.raw()),
        remote_signer: None,
        signing_authorization: None,
    }))
}

async fn create_signed_user(
    mutator: &AutoCommitMutator,
    context: &RequestContext,
    name: &str,
    age: i64,
) -> DocID {
    let mut doc = Document::new(users_schema());
    doc.set("name", NormalValue::String(name.to_owned()))
        .unwrap();
    doc.set("age", NormalValue::Int(age)).unwrap();
    mutator
        .create_as(context, "Users", doc)
        .await
        .unwrap()
        .doc_id
}

async fn set_age(db: &Arc<DB>, doc_id: &DocID, age: i64) {
    let mut doc = Document::new(users_schema());
    doc.set_id(doc_id.clone());
    doc.set("age", NormalValue::Int(age)).unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .update("Users", doc, ["age".to_string()].into_iter().collect())
        .await
        .unwrap();
}

type RacingWriteFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
type RacingWrite = Arc<dyn Fn() -> RacingWriteFuture + Send + Sync>;

/// Commits `race` once, after the first attempt has read and before it
/// commits.
struct FilterMovingStore {
    inner: Arc<RegolithStore>,
    race: RacingWrite,
    armed: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl storage::corekv::private::Sealed for FilterMovingStore {}

#[async_trait::async_trait]
impl storage::corekv::Store for FilterMovingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(
        &self,
        readonly: bool,
    ) -> storage::corekv::Result<Box<dyn storage::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        let attempt = Box::new(FilterMovingAttempt {
            inner: attempt,
            race: Arc::clone(&self.race),
            armed: Arc::clone(&self.armed),
            attempts: Arc::clone(&self.attempts),
        });
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct FilterMovingAttempt {
    inner: storage::corekv::RetryAttempt,
    race: RacingWrite,
    armed: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl storage::corekv::RetryAttemptFn for FilterMovingAttempt {
    fn run<'a>(&'a mut self, txn: &'a mut dyn storage::corekv::RetryTxn) -> RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let output = self.inner.run(txn).await?;
            if self.armed.swap(false, Ordering::SeqCst) {
                (self.race)().await;
            }
            Ok(output)
        })
    }
}

#[test]
fn a_conflicted_filtered_truncate_rereads_its_matches() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let racer = Arc::new(DB::open((*inner).clone()).await.unwrap());
        racer
            .add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let alice = create_user(&AutoCommitMutator::new(Arc::clone(&racer)), "Alice", 30).await;
        let armed = Arc::new(AtomicBool::new(true));
        let attempts = Arc::new(AtomicUsize::new(0));
        let race: RacingWrite = {
            let racer = Arc::clone(&racer);
            Arc::new(move || {
                let (racer, alice) = (Arc::clone(&racer), alice.clone());
                Box::pin(async move { set_age(&racer, &alice, 31).await })
            })
        };
        let store = FilterMovingStore {
            inner: Arc::clone(&inner),
            race,
            armed: Arc::clone(&armed),
            attempts: Arc::clone(&attempts),
        };
        let db = Arc::new(DB::open(store).await.unwrap());

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(30)))
            .await
            .unwrap();

        assert!(
            attempts.load(Ordering::SeqCst) >= 2,
            "the first page conflicted and ran again"
        );
        let docs = AutoCommitFetcher::new(db).get_all("Users").await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].get("age"), Some(&NormalValue::Int(31)));
    })
    .unwrap()
}

async fn run(queries: &dyn QueryExecutor, request: &str) -> serde_json::Value {
    let txn = queries.begin_txn(false).await.unwrap();
    let response = queries
        .execute_in_txn(QueryRequest::new(request), &txn)
        .await;
    assert!(!response.has_errors(), "{request}: {:?}", response.errors);
    queries.commit_txn(&txn).await.unwrap();
    response.data.unwrap()
}

#[test]
fn a_filtered_truncate_rereads_after_a_related_document_leaves_the_filter() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let racer = Arc::new(DB::open((*inner).clone()).await.unwrap());
        let ctx = RequestContext::ambient();
        racer
            .add_collection(&ctx, "type Author { name: String }")
            .await
            .unwrap();
        racer
            .add_collection(&ctx, "type Book { title: String author: Author }")
            .await
            .unwrap();
        let queries: Arc<dyn QueryExecutor> =
            Arc::new(query::QueryRunner::with_arc_registry_and_provider(
                LensedAutoCommitFetcher::new(Arc::clone(&racer)),
                DbCollectionProvider::new_arc(Arc::clone(&racer)),
                Arc::new(DbTransactionRegistry::new(Arc::clone(&racer))),
            ));
        let created = run(
            queries.as_ref(),
            r#"mutation { add_Author(input: {name: "Alice"}) { _docID } }"#,
        )
        .await;
        let author = created["add_Author"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();
        run(
            queries.as_ref(),
            &format!(
                r#"mutation {{ add_Book(input: {{title: "Kept", author: "{author}"}}) {{ _docID }} }}"#
            ),
        )
        .await;

        let rename = format!(
            r#"mutation {{ update_Author(docID: "{author}", input: {{name: "Bob"}}) {{ _docID }} }}"#
        );
        let race: RacingWrite = {
            let queries = Arc::clone(&queries);
            Arc::new(move || {
                let (queries, rename) = (Arc::clone(&queries), rename.clone());
                Box::pin(async move {
                    run(queries.as_ref(), &rename).await;
                })
            })
        };
        let attempts = Arc::new(AtomicUsize::new(0));
        let store = FilterMovingStore {
            inner: Arc::clone(&inner),
            race,
            armed: Arc::new(AtomicBool::new(true)),
            attempts: Arc::clone(&attempts),
        };
        let db = Arc::new(DB::open(store).await.unwrap());
        let by_alice: Filter = serde_json::json!({"author": {"name": {"_eq": "Alice"}}}).into();

        db.truncate_collection_as(&ctx, "Book", Some(&by_alice))
            .await
            .unwrap();

        assert!(
            attempts.load(Ordering::SeqCst) >= 2,
            "the rename conflicted with the page's selection"
        );
        let books = run(queries.as_ref(), "query { Book { title } }").await;
        assert_eq!(books["Book"], serde_json::json!([{"title": "Kept"}]));
    })
    .unwrap()
}

#[test]
fn filtered_truncate_includes_soft_deleted_documents() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());

        let mut doc = Document::new(users_schema());
        doc.set("name", NormalValue::String("Alice".into()))
            .unwrap();
        doc.set("age", NormalValue::Int(30)).unwrap();
        let created = mutator.create("Users", doc).await.unwrap();
        mutator.delete("Users", &created.doc_id).await.unwrap();

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(30)))
            .await
            .unwrap();
        create_user(&mutator, "Alice", 31).await;

        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .unwrap()
}

#[test]
fn filtered_truncate_removes_only_the_matches_of_a_branchable_collection() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), r#"type Users @branchable { name: String @index(name: "users_name", unique: true) age: Int }"#)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        create_user(&mutator, "Alice", 30).await;
        create_user(&mutator, "Bob", 40).await;

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(30)))
            .await
            .unwrap();
        create_user(&mutator, "Alice", 31).await;

        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            2
        );
    })
    .unwrap()
}

async fn collection_blocks(db: &Arc<DB>) -> Vec<(Cid, Vec<String>)> {
    let txn = db.new_txn(true).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    let systemstore = txn.systemstore().unwrap();
    let mut iter = blockstore.iterator(IterOptions::new()).await.unwrap();
    let mut blocks = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let Ok(key) = BlockstoreKey::from_bytes(&pair.key) else {
            continue;
        };
        let Ok(block) = defra_core::Block::from_dag_cbor(&pair.value) else {
            continue;
        };
        if !matches!(block.delta, defra_core::CrdtDelta::Collection(_)) {
            continue;
        }
        let owners = db::docid::map::get_doc_ids_for_block(&systemstore, &key.cid.to_string())
            .await
            .unwrap();
        blocks.push((key.cid, owners));
    }
    iter.close().await.unwrap();
    drop(systemstore);
    drop(blockstore);
    let _ = txn.discard();
    blocks.sort_by_key(|(cid, _)| cid.to_string());
    blocks
}

async fn collection_signatures(db: &Arc<DB>) -> Vec<(Cid, Vec<String>)> {
    let txn = db.new_txn(true).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    let systemstore = txn.systemstore().unwrap();
    let mut iter = blockstore.iterator(IterOptions::new()).await.unwrap();
    let mut signatures = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        let Ok(block) = defra_core::Block::from_dag_cbor(&pair.value) else {
            continue;
        };
        if !matches!(block.delta, defra_core::CrdtDelta::Collection(_)) {
            continue;
        }
        if let Some(signature) = block.signature {
            if blockstore
                .get(&signature.to_bytes())
                .await
                .unwrap()
                .is_none()
            {
                continue;
            }
            let owners =
                db::docid::map::get_doc_ids_for_block(&systemstore, &signature.to_string())
                    .await
                    .unwrap();
            signatures.push((signature, owners));
        }
    }
    iter.close().await.unwrap();
    drop(systemstore);
    drop(blockstore);
    let _ = txn.discard();
    signatures.sort_by_key(|(cid, _)| cid.to_string());
    signatures
}

async fn block_is_held(db: &Arc<DB>, cid: &Cid) -> bool {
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

#[test]
#[mantra_macros::req_test("defra.collection.truncate.filter_branchable")]
#[mantra_macros::req_test("defra.collection.truncate_ownership")]
fn branchable_collection_blocks_have_no_document_owners_and_follow_truncate() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Users @branchable { name: String @index(name: "users_name", unique: true) age: Int }"#,
        )
        .await
        .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let alice = create_user(&mutator, "Alice", 30).await;
        create_user(&mutator, "Bob", 40).await;
        set_age(&db, &alice, 31).await;

        let before = collection_blocks(&db).await;
        assert!(!before.is_empty());
        assert!(
            before.iter().all(|(_, owners)| owners.is_empty()),
            "collection blocks name document owners: {before:?}"
        );
        let before_cids: rapidhash::RapidHashSet<_> =
            before.iter().map(|(cid, _)| *cid).collect();

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(31)))
            .await
            .unwrap();
        let after_filtered = collection_blocks(&db).await;
        let after_cids: rapidhash::RapidHashSet<_> =
            after_filtered.iter().map(|(cid, _)| *cid).collect();
        assert!(before_cids.is_subset(&after_cids));
        assert!(
            after_filtered.iter().all(|(_, owners)| owners.is_empty()),
            "filtered truncate left a collection block owner: {after_filtered:?}"
        );

        db.truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap();
        assert!(
            collection_blocks(&db).await.is_empty(),
            "unfiltered truncate left collection blocks behind"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection.truncate.filter_branchable")]
#[mantra_macros::req_test("defra.collection.truncate_ownership")]
fn branchable_collection_signatures_lose_truncated_document_owners() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = signing();
        db.add_collection(
            &context,
            r#"type Users @branchable { name: String @index(name: "users_name", unique: true) age: Int }"#,
        )
        .await
        .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let alice = create_signed_user(&mutator, &context, "Alice", 30).await;
        let bob = create_signed_user(&mutator, &context, "Bob", 40).await;

        let before = collection_signatures(&db).await;
        assert!(!before.is_empty(), "the collection blocks are signed");
        assert!(
            before
                .iter()
                .any(|(_, owners)| owners.contains(&alice.to_string())),
            "Alice owns a collection signature before truncate: {before:?}"
        );

        db.truncate_collection_as(&context, "Users", Some(&age_filter(30)))
            .await
            .unwrap();

        let after_filtered = collection_signatures(&db).await;
        assert!(
            after_filtered
                .iter()
                .all(|(_, owners)| !owners.contains(&alice.to_string())),
            "filtered truncate left Alice on a collection signature: {after_filtered:?}"
        );
        assert!(
            after_filtered
                .iter()
                .any(|(_, owners)| owners.contains(&bob.to_string())),
            "Bob's collection signatures stay owned: {after_filtered:?}"
        );
        let txn = db.new_txn(true).await.unwrap();
        for (signature, _) in &after_filtered {
            assert!(db::block::attribution::collection_signature_version(&txn.systemstore().unwrap(), signature).await.unwrap().is_some(),
                "kept collection signature {signature} has no collection attribution");
        }
        txn.discard().unwrap();

        db.truncate_collection_as(&context, "Users", None)
            .await
            .unwrap();
        assert!(
            collection_signatures(&db).await.is_empty(),
            "unfiltered truncate left collection signatures owned"
        );
        for (signature, _) in before {
            assert!(
                !block_is_held(&db, &signature).await,
                "unfiltered truncate left signature {signature} stored"
            );
            let txn = db.new_txn(true).await.unwrap();
            assert!(!db::block::attribution::is_denied(&txn.systemstore().unwrap(), &signature).await.unwrap(), "cleanup does not permanently blacklist shared signature CIDs");
            assert!(db::docid::map::get_doc_ids_for_block(&txn.systemstore().unwrap(), &signature.to_string()).await.unwrap().is_empty(), "a denial marker grants no document ownership");
            txn.discard().unwrap();
        }
    })
    .unwrap()
}

/// Both truncates remove two documents in one pass, so a pass that dropped
/// only its first document from the collection signatures would leave the
/// other named.
#[test]
#[mantra_macros::req_test("defra.collection.truncate.filter_branchable")]
#[mantra_macros::req_test("defra.collection.truncate_ownership")]
fn a_truncate_of_two_documents_takes_both_off_the_collection_signatures() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = signing();
        db.add_collection(
            &context,
            r#"type Users @branchable { name: String @index(name: "users_name", unique: true) age: Int }"#,
        )
        .await
        .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let mut removed = Vec::new();
        for name in ["Alice", "Carol"] {
            removed.push(create_signed_user(&mutator, &context, name, 30).await.to_string());
        }
        let mut kept = Vec::new();
        for name in ["Bob", "Dave"] {
            kept.push(create_signed_user(&mutator, &context, name, 40).await.to_string());
        }
        let before = collection_signatures(&db).await;
        let named = |signatures: &[(Cid, Vec<String>)], doc_id: &String| {
            signatures.iter().any(|(_, owners)| owners.contains(doc_id))
        };
        assert!(removed.iter().chain(&kept).all(|id| named(&before, id)));

        db.truncate_collection_as(&context, "Users", Some(&age_filter(30)))
            .await
            .unwrap();
        let after = collection_signatures(&db).await;
        assert!(!removed.iter().any(|id| named(&after, id)), "{after:?}");
        assert!(kept.iter().all(|id| named(&after, id)), "{after:?}");

        db.truncate_collection_as(&context, "Users", None)
            .await
            .unwrap();
        let txn = db.new_txn(true).await.unwrap();
        for (signature, _) in before {
            let owners = db::docid::map::get_doc_ids_for_block(
                &txn.systemstore().unwrap(),
                &signature.to_string(),
            )
            .await
            .unwrap();
            assert!(owners.is_empty(), "{signature} still names {owners:?}");
        }
        txn.discard().unwrap();
    })
    .unwrap()
}

#[test]
fn filtered_truncate_removes_only_matching_searchable_encryption_records() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let alice = create_user(&mutator, "Alice", 30).await;
        let bob = create_user(&mutator, "Bob", 40).await;
        let alice_key = DatastoreSE::new(
            users_schema().collection_id,
            "users-name",
            vec![1],
            alice.to_string(),
        )
        .bytes();
        let bob_key = DatastoreSE::new(
            users_schema().collection_id,
            "users-name",
            vec![2],
            bob.to_string(),
        )
        .bytes();

        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        datastore.set(&alice_key, b"alice").await.unwrap();
        datastore.set(&bob_key, b"bob").await.unwrap();
        drop(datastore);
        txn.commit().await.unwrap();

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(30)))
            .await
            .unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        assert!(datastore.get(&alice_key).await.unwrap().is_none());
        assert!(datastore.get(&bob_key).await.unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn unfiltered_truncate_removes_searchable_encryption_records() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let alice = create_user(&mutator, "Alice", 30).await;
        let alice_key = DatastoreSE::new(
            users_schema().collection_id,
            "users-name",
            vec![1],
            alice.to_string(),
        )
        .bytes();
        // A replicator keeps artifacts for documents it does not hold.
        let unheld_key = DatastoreSE::new(
            users_schema().collection_id,
            "users-name",
            vec![2],
            "bae-unheld",
        )
        .bytes();
        let other_key =
            DatastoreSE::new("other-collection", "users-name", vec![3], "bae-other").bytes();

        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        for key in [&alice_key, &unheld_key, &other_key] {
            datastore.set(key, b"").await.unwrap();
        }
        drop(datastore);
        txn.commit().await.unwrap();

        db.truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap();

        let txn = db.new_txn(true).await.unwrap();
        let datastore = txn.datastore().unwrap();
        assert!(datastore.get(&alice_key).await.unwrap().is_none());
        assert!(datastore.get(&unheld_key).await.unwrap().is_none());
        assert!(datastore.get(&other_key).await.unwrap().is_some());
    })
    .unwrap()
}

#[test]
fn filtered_truncate_processes_more_than_one_chunk() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let schema_sdl = "type Users { age: Int seq: Int }";
        let schema = parsed(schema_sdl);
        db.add_collection(&defra_core::RequestContext::ambient(), schema_sdl)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        for seq in 0..=1000 {
            let mut doc = Document::new(schema.clone());
            doc.set("age", NormalValue::Int(30)).unwrap();
            doc.set("seq", NormalValue::Int(seq)).unwrap();
            mutator.create("Users", doc).await.unwrap();
        }

        db.truncate_collection_as(&RequestContext::ambient(), "Users", Some(&age_filter(30)))
            .await
            .unwrap();

        assert!(AutoCommitFetcher::new(db)
            .get_all("Users")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap()
}

#[test]
fn filtered_truncate_in_a_transaction_is_refused_and_removes_nothing() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        create_user(&AutoCommitMutator::new(db.clone()), "Alice", 30).await;
        let in_txn = RequestContext::ambient().with_txn(Some(TxnId { start: 0, route: 1 }));

        let error = db
            .truncate_collection_as(&in_txn, "Users", Some(&age_filter(30)))
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "filtered truncate cannot run in a transaction"
        );
        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .unwrap()
}

#[test]
fn unfiltered_truncate_in_a_transaction_applies_at_once() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        create_user(&AutoCommitMutator::new(db.clone()), "Alice", 30).await;
        let in_txn = RequestContext::ambient().with_txn(Some(TxnId { start: 0, route: 1 }));

        db.truncate_collection_as(&in_txn, "Users", None)
            .await
            .unwrap();

        assert!(AutoCommitFetcher::new(db)
            .get_all("Users")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap()
}

#[test]
fn a_filter_that_is_not_one_is_refused_with_go_text() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        create_user(&AutoCommitMutator::new(db.clone()), "Alice", 30).await;

        for (filter, expected) in [
            (Filter::Source("  ".into()), "filter cannot be empty"),
            (
                Filter::from(serde_json::json!(4)),
                "unsupported filter type",
            ),
            (
                Filter::from(serde_json::json!(null)),
                "unsupported filter type",
            ),
        ] {
            let error = db
                .truncate_collection_as(&RequestContext::ambient(), "Users", Some(&filter))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), expected);
        }
        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Users")
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .unwrap()
}

#[test]
fn a_source_text_filter_truncates_what_it_matches() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        create_user(&mutator, "Alice", 30).await;
        create_user(&mutator, "Bob", 40).await;

        db.truncate_collection_as(
            &RequestContext::ambient(),
            "Users",
            Some(&Filter::Source("{age: {_eq: 30}}".into())),
        )
        .await
        .unwrap();

        let docs = AutoCommitFetcher::new(db).get_all("Users").await.unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(
            docs[0].get("name"),
            Some(&NormalValue::String("Bob".into()))
        );
    })
    .unwrap()
}

#[test]
fn truncating_a_missing_collection_names_it() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());

        let error = db
            .truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            db::Error::CollectionNotFound(name) if name == "Users"
        ));
    })
    .unwrap()
}

fn named_schema_sdl(name: &str) -> String {
    format!(r#"type {name} {{ name: String @index(name: "{name}_name") }}"#)
}

fn named_schema(name: &str) -> CollectionVersion {
    parsed(&named_schema_sdl(name))
}

async fn create_named(db: &Arc<DB>, collection: &str) {
    let mut doc = Document::new(named_schema(collection));
    doc.set("name", NormalValue::String(collection.to_owned()))
        .unwrap();
    AutoCommitMutator::new(db.clone())
        .create(collection, doc)
        .await
        .unwrap();
}

async fn datastore_keys(db: &Arc<DB>, prefix: &[u8]) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    iter.close().await.unwrap();
    count
}

/// The entries of `collection`'s one index.
async fn index_keys(db: &Arc<DB>, collection: &str) -> usize {
    let collection = db.get_collection(collection).unwrap().unwrap();
    let index = &collection.get_indexes()[0];
    datastore_keys(
        db,
        &IndexDataStoreKey::index_prefix(collection.resolved_root_id(), index.id),
    )
    .await
}

/// A collection whose short ID is written as the byte of a family other
/// collections keep their keys in (100 is `d`, the documents; 118 is `v`,
/// their schema versions) is truncated without touching those keys, and its
/// own index entries are gone.
#[test]
fn truncating_a_collection_whose_short_id_spells_a_family_keeps_other_collections() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            &named_schema_sdl("Kept"),
        )
        .await
        .unwrap();
        create_named(&db, "Kept").await;
        let mut spelled = Vec::new();
        for n in 0..200 {
            let name = format!("Filler{n}");
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                &named_schema_sdl(&name),
            )
            .await
            .unwrap();
            let short_id = db
                .get_collection(&name)
                .unwrap()
                .unwrap()
                .resolved_root_id();
            if short_id == u32::from(b'd') || short_id == u32::from(b'v') {
                create_named(&db, &name).await;
                spelled.push(name);
            }
            if short_id > u32::from(b'v') {
                break;
            }
        }
        assert_eq!(spelled.len(), 2, "no collection got short ID 100 or 118");
        let kept_id = named_schema("Kept").collection_id;
        let kept_documents = datastore_keys(&db, format!("/d/{kept_id}/").as_bytes()).await;
        let kept_versions = datastore_keys(&db, format!("/v/{kept_id}/").as_bytes()).await;
        let kept_entries = index_keys(&db, "Kept").await;
        assert!(kept_documents > 0 && kept_versions > 0 && kept_entries > 0);

        for name in &spelled {
            assert!(index_keys(&db, name).await > 0);
            db.truncate_collection_as(&RequestContext::ambient(), name, None)
                .await
                .unwrap();
            assert_eq!(index_keys(&db, name).await, 0);
            assert!(AutoCommitFetcher::new(db.clone())
                .get_all(name)
                .await
                .unwrap()
                .is_empty());
        }

        assert_eq!(
            datastore_keys(&db, format!("/d/{kept_id}/").as_bytes()).await,
            kept_documents
        );
        assert_eq!(
            datastore_keys(&db, format!("/v/{kept_id}/").as_bytes()).await,
            kept_versions
        );
        assert_eq!(index_keys(&db, "Kept").await, kept_entries);
        assert_eq!(
            AutoCommitFetcher::new(db)
                .get_all("Kept")
                .await
                .unwrap()
                .len(),
            1
        );
    })
    .unwrap()
}

/// Truncate removes a document's DocID mapping and its blocks' ownership:
/// before it the genesis field block is owned by the DocID, after it the
/// DocID resolves to nothing and the block has no owner.
#[test]
#[mantra_macros::req_test("defra.collection.truncate_ownership")]
fn truncate_removes_doc_id_mappings_and_block_ownership() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mut doc = Document::new(users_schema());
        doc.set("name", NormalValue::String("Alice".to_owned()))
            .unwrap();
        doc.set("age", NormalValue::Int(30)).unwrap();
        let created = AutoCommitMutator::new(db.clone())
            .create("Users", doc)
            .await
            .unwrap();
        let composite =
            defra_core::Block::from_dag_cbor(created.commit_block.as_ref().unwrap()).unwrap();
        let field = composite.links.unwrap()[0].link.to_string();
        let doc_id = created.doc_id.to_string();

        let lookups = || {
            let db = db.clone();
            let (field, doc_id) = (field.clone(), doc_id.clone());
            async move {
                let txn = db.new_txn(true).await.unwrap();
                let systemstore = txn.systemstore().unwrap();
                let owners = db::docid::map::get_doc_ids_for_block(&systemstore, &field)
                    .await
                    .unwrap();
                let resolves = db::docid::map::get_doc_ref(&systemstore, &doc_id)
                    .await
                    .unwrap()
                    .is_some();
                drop(systemstore);
                let _ = txn.discard();
                (owners, resolves)
            }
        };
        assert_eq!(lookups().await, (vec![doc_id.clone()], true));
        db.truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap();
        assert_eq!(lookups().await, (Vec::<String>::new(), false));
    })
    .unwrap()
}

const SEARCHABLE_SDL: &str = r#"type Notes {
    body: String @fulltext
    embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 4, hnsw: {metric: COSINE}})
}"#;

fn searchable_schema() -> CollectionVersion {
    parsed(SEARCHABLE_SDL)
}

async fn create_note(mutator: &AutoCommitMutator, body: &str, embedding: [f32; 4]) -> DocID {
    let mut doc = Document::new(searchable_schema());
    doc.set("body", NormalValue::String(body.to_owned()))
        .unwrap();
    doc.set("embedding", NormalValue::Float32Array(embedding.to_vec()))
        .unwrap();
    mutator.create("Notes", doc).await.unwrap().doc_id
}

async fn note_body_scores(db: &Arc<DB>, term: &str) -> rapidhash::RapidHashMap<String, f64> {
    let txn = db.new_txn(true).await.unwrap();
    db::DbDocFetcher::new(txn)
        .search_fulltext_scored("Notes", "body", term)
        .await
        .unwrap()
}

async fn note_vector_hits(db: &Arc<DB>, index_id: u32) -> Vec<u64> {
    let txn = db.new_txn(false).await.unwrap();
    db::DbDocFetcher::new(txn)
        .vector_search("Notes", index_id, &[1.0, 0.0, 0.0, 0.0], 1, None)
        .await
        .unwrap()
        .short_ids
}

/// An unfiltered truncate clears every index family, not only the ordered
/// entries: the full-text postings and BM25 statistics and the vector graph.
/// A document re-added afterwards is scored from a corpus holding only itself.
#[test]
fn truncate_clears_fulltext_and_vector_index_families() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), SEARCHABLE_SDL)
            .await
            .unwrap();
        let collection = db.get_collection("Notes").unwrap().unwrap();
        let short_id = collection.resolved_root_id();
        let vector_index = collection
            .get_indexes()
            .iter()
            .find(|index| index.is_vector())
            .unwrap()
            .id;
        let mutator = AutoCommitMutator::new(db.clone());
        let first = create_note(&mutator, "athlete", [1.0, 0.0, 0.0, 0.0]).await;

        let fresh = (4.0f64 / 3.0).ln();
        let before = note_body_scores(&db, "athlete").await;
        assert_eq!(before.len(), 1);
        assert!(
            (before[&first.to_string()] - fresh).abs() < 1e-9,
            "one matching posting over one document scores ln(4/3): {before:?}"
        );
        assert_eq!(note_vector_hits(&db, vector_index).await.len(), 1);

        db.truncate_collection_as(&RequestContext::ambient(), "Notes", None)
            .await
            .unwrap();

        let fulltext_prefix = storage::index::FullTextIndex::prefix_for(
            short_id,
            db::index::fulltext_index_id("body"),
        );
        assert_eq!(
            datastore_keys(&db, &fulltext_prefix).await,
            0,
            "no posting or BM25 statistic outlives the truncate"
        );
        assert_eq!(
            datastore_keys(
                &db,
                &storage::keys::datastore::vector_epoch_prefix(short_id, vector_index, 0)
            )
            .await,
            0,
            "no vector node or trained state outlives the truncate"
        );
        assert!(
            note_body_scores(&db, "athlete").await.is_empty(),
            "a purged document is not scored"
        );
        assert!(
            note_vector_hits(&db, vector_index).await.is_empty(),
            "a purged document is not a vector candidate"
        );

        let readded = create_note(&mutator, "athlete", [1.0, 0.0, 0.0, 0.0]).await;
        let after = note_body_scores(&db, "athlete").await;
        assert_eq!(after.len(), 1);
        assert!(
            (after[&readded.to_string()] - fresh).abs() < 1e-9,
            "a re-added document is scored from the truncated corpus alone: {after:?}"
        );
    })
    .unwrap()
}

/// The deferred state a retained version's index keeps is cleared too: the
/// truncated collection's cached definition names only the indexes it takes
/// writes for, and an index it no longer declares keeps its records.
#[test]
fn truncate_clears_a_deferred_index_declared_by_another_version() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Tallies { count: Int @crdt(type: "pcounter") }"#,
        )
        .await
        .unwrap();
        let active = db.get_collection("Tallies").unwrap().unwrap();
        let short_id = active.resolved_root_id();
        let retained_id = 7;
        let mut retained = active.schema().clone();
        retained.version_id = "bafyreitruncatedeferredstateversion".to_string();
        retained.is_active = false;
        retained.indexes.push(schema::IndexDescription {
            name: "by_count".to_string(),
            id: retained_id,
            fields: vec![schema::IndexedFieldDescription {
                name: "count".to_string(),
                descending: false,
            }],
            unique: false,
            kind: None,
            auto_generated: false,
        });
        let log = storage::keys::index_pending_log(short_id, retained_id);

        let txn = db.new_txn(false).await.unwrap();
        {
            let systemstore = txn.systemstore().unwrap();
            systemstore
                .set(
                    &storage::keys::systemstore::CollectionKey::new(&retained.version_id).bytes(),
                    &serde_json::to_vec(&retained).unwrap(),
                )
                .await
                .unwrap();
            systemstore
                .set(
                    &storage::keys::systemstore::CollectionVersionKey::new(
                        &retained.collection_id,
                        &retained.version_id,
                    )
                    .bytes(),
                    b"1",
                )
                .await
                .unwrap();
        }
        {
            let datastore = txn.datastore().unwrap();
            datastore
                .set(
                    &storage::keys::index_position_key(short_id, retained_id, 1),
                    b"",
                )
                .await
                .unwrap();
            datastore.append(&log, b"entry", None).await.unwrap();
        }
        txn.commit().await.unwrap();
        let head_before = {
            let txn = db.new_txn(true).await.unwrap();
            txn.datastore().unwrap().get(log.head_key()).await.unwrap()
        };
        assert_eq!(
            datastore_keys(
                &db,
                &storage::keys::index_position_prefix(short_id, retained_id)
            )
            .await,
            1
        );
        assert_eq!(datastore_keys(&db, log.entry_prefix()).await, 1);

        db.truncate_collection_as(&RequestContext::ambient(), "Tallies", None)
            .await
            .unwrap();

        assert_eq!(
            datastore_keys(
                &db,
                &storage::keys::index_position_prefix(short_id, retained_id)
            )
            .await,
            0,
            "a retained version's position records are cleared"
        );
        assert_eq!(
            datastore_keys(&db, log.entry_prefix()).await,
            0,
            "a retained version's pending rows are cleared"
        );
        let txn = db.new_txn(true).await.unwrap();
        assert_eq!(
            txn.datastore().unwrap().get(log.head_key()).await.unwrap(),
            head_before,
            "the log head is not rewound"
        );
    })
    .unwrap()
}

/// The sweep deletes a bounded page at a time and resumes after its last key,
/// so an index holding more keys than one page is still cleared whole.
#[test]
fn truncate_clears_index_entries_across_several_pages() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        for n in 0..400 {
            create_user(&mutator, &format!("u{n}"), n).await;
        }
        assert!(index_keys(&db, "Users").await > 256, "more than one page");
        db.truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap();
        assert_eq!(index_keys(&db, "Users").await, 0);
    })
    .unwrap()
}

/// A store whose retried attempts see a competitor commit one index entry,
/// once the attempt that sweeps the index prefix has already staged its
/// deletes and before it commits. That is the window the page loop could miss
/// an entry in; what closes it is the sweep's validated range, so the attempt
/// conflicts and the rerun deletes the entry.
struct LateIndexWriteStore {
    inner: Arc<RegolithStore>,
    /// The raw (namespaced) prefix the sweep deletes under.
    watched: Vec<u8>,
    /// The raw key and value the competitor commits into it.
    late: (Vec<u8>, Vec<u8>),
    fired: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl storage::corekv::private::Sealed for LateIndexWriteStore {}

#[async_trait::async_trait]
impl storage::corekv::Store for LateIndexWriteStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(
        &self,
        readonly: bool,
    ) -> storage::corekv::Result<Box<dyn storage::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        // The attempt's own writes are seen before they are staged, so the
        // competitor can wait until the sweep that owns this prefix has run.
        let swept = Arc::new(AtomicBool::new(false));
        let watched = Arc::clone(&swept);
        let prefix = self.watched.clone();
        let attempt = storage::corekv::intercept_retry_writes(
            attempt,
            Arc::new(move |key: &[u8], _value: Option<&[u8]>| {
                if key.starts_with(&prefix) {
                    watched.store(true, Ordering::SeqCst);
                }
                Ok(())
            }),
        );
        let wrapped = LateIndexWriteAttempt {
            inner: attempt,
            store: Arc::clone(&self.inner),
            late: self.late.clone(),
            swept,
            fired: Arc::clone(&self.fired),
            attempts: Arc::clone(&self.attempts),
        };
        self.inner.transact_retry(options, Box::new(wrapped)).await
    }
}

struct LateIndexWriteAttempt {
    inner: storage::corekv::RetryAttempt,
    store: Arc<RegolithStore>,
    late: (Vec<u8>, Vec<u8>),
    swept: Arc<AtomicBool>,
    fired: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
}

impl storage::corekv::RetryAttemptFn for LateIndexWriteAttempt {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let value = self.inner.run(retry).await?;
            // The sweep has staged its deletes: commit an entry after what it
            // read, as a concurrent writer would, before it commits itself.
            if self.swept.load(Ordering::SeqCst) && !self.fired.swap(true, Ordering::SeqCst) {
                let mut competitor =
                    storage::corekv::Store::new_txn(self.store.as_ref(), false).await?;
                storage::corekv::Writer::set(&mut competitor, &self.late.0, &self.late.1).await?;
                storage::corekv::Txn::commit(competitor).await?;
            }
            Ok(value)
        })
    }
}

/// Truncate deletes every index entry, including one a concurrent writer
/// commits after the sweep has read past it and before the sweep commits: the
/// sweep's range is validated, so its commit conflicts and reruns, and the
/// rerun reads and deletes the entry. A page loop that resumed after its last
/// key on a fresh unvalidated scan would leave it behind.
#[test]
fn an_index_entry_written_during_the_sweep_is_deleted_too() {
    workers::block_on(async {
        let inner = Arc::new(RegolithStore::in_memory().unwrap());
        let seeder = Arc::new(DB::open((*inner).clone()).await.unwrap());
        seeder
            .add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(Arc::clone(&seeder));
        for n in 0..400 {
            create_user(&mutator, &format!("u{n}"), n).await;
        }
        let collection = seeder.get_collection("Users").unwrap().unwrap();
        drop(mutator);
        drop(seeder);
        let mut late_key = IndexDataStoreKey::index_prefix(
            collection.resolved_root_id(),
            collection.get_indexes()[0].id,
        );
        late_key.extend_from_slice(b"zzzz written after the sweep read past");
        let fired = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(AtomicUsize::new(0));
        let store = LateIndexWriteStore {
            inner: Arc::clone(&inner),
            watched: namespaced(
                Namespace::Datastore,
                &IndexDataStoreKey::index_prefix(
                    collection.resolved_root_id(),
                    collection.get_indexes()[0].id,
                ),
            ),
            late: (
                namespaced(Namespace::Datastore, &late_key),
                b"late".to_vec(),
            ),
            fired: Arc::clone(&fired),
            attempts: Arc::clone(&attempts),
        };
        let db = Arc::new(DB::open(store).await.unwrap());

        db.truncate_collection_as(&RequestContext::ambient(), "Users", None)
            .await
            .unwrap();

        assert!(
            fired.load(Ordering::SeqCst),
            "the sweep must have run and the competitor fired"
        );
        assert!(
            attempts.load(Ordering::SeqCst) >= 2,
            "the sweep must notice the entry that landed in its range and run again, got {} attempt(s)",
            attempts.load(Ordering::SeqCst)
        );
        assert_eq!(
            index_keys(&db, "Users").await,
            0,
            "an entry written into the swept prefix must not survive the sweep"
        );
    })
    .unwrap()
}

/// A definition holding HNSW parameters a search engine rejects still names
/// keys truncate must delete: the collection truncates, the vector epoch is
/// empty, and a document can be added again.
#[test]
fn truncate_of_an_empty_collection_does_not_build_its_vector_index() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Notes {
                embedding: [Float32!] @index(name: "by_embedding", vector: {dimensions: 4, hnsw: {M: 513}})
            }"#,
        )
        .await
        .unwrap();
        let collection = db.get_collection("Notes").unwrap().unwrap();
        let short_id = collection.resolved_root_id();
        let index_id = collection.get_indexes()[0].id;

        db.truncate_collection_as(&RequestContext::ambient(), "Notes", None)
            .await
            .expect("an invalid parameter must not block deleting its keys");
        assert_eq!(
            datastore_keys(
                &db,
                &storage::keys::datastore::vector_epoch_prefix(short_id, index_id, 0)
            )
            .await,
            0
        );
    })
    .unwrap()
}
