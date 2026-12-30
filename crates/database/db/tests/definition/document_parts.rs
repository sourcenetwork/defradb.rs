//! Documents written before part IDs existed are brought into the field
//! format at open, a page at a time, and read exactly as before.
//!
//! A legacy store is made from a current one by doing what an earlier release
//! did: no part IDs for the collection version and each document one whole
//! CBOR value. (The fixtures main wrote are opened end to end in
//! `crates/entry-points/defra-node/tests/integration/legacy_store_rewrite.rs`.)

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use crdt::stored::StoredDocument;
use db::definition::migration::document_parts::{CURRENT_DOCUMENT_FORMAT, DOCUMENT_FORMAT_KEY};
use db::{AutoCommitMutator, DB};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use storage::corekv::{
    private::Sealed, IterOptions, Reader, Result, RetryAttempt, RetryAttemptError,
    RetryAttemptValue, RetryOptions, Store, Txn, Writer,
};
use storage::RegolithStore;

const SDL: &str = r#"
type Users {
    name: String
    age: Int
    bio: String
    tags: [String]
}
"#;

/// Enough documents for several pages of the migration (a page is 1 MiB).
const DOCUMENTS: usize = 240;

type Reads = BTreeMap<String, BTreeMap<String, NormalValue>>;

fn reads_of(doc: &Document) -> BTreeMap<String, NormalValue> {
    doc.values()
        .keys()
        .filter_map(|name| {
            doc.get(name)
                .filter(|value| !value.is_nil())
                .map(|value| (name.clone(), value.clone()))
        })
        .collect()
}

async fn read_all(db: &Arc<DB>, ids: &[DocID]) -> Reads {
    let mutator = AutoCommitMutator::new(db.clone());
    let mut reads = Reads::new();
    for id in ids {
        let doc = mutator.get_for_update("Users", id).await.unwrap().unwrap();
        reads.insert(id.to_string(), reads_of(&doc));
    }
    reads
}

/// Raw entries under one prefix of the whole store.
async fn raw(store: &RegolithStore, prefix: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let txn = store.new_txn(true).await.unwrap();
    let mut iter = txn
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut entries = Vec::new();
    while let Some(pair) = iter.next().await.unwrap() {
        entries.push((pair.key.to_vec(), pair.value.to_vec()));
    }
    entries
}

/// Writes documents with this release, then turns the store into what an
/// earlier release left: no part IDs, whole CBOR values, no format stamp.
/// Returns the documents' IDs and how they read.
async fn legacy_store(path: &Path) -> (Vec<DocID>, Reads) {
    let store = RegolithStore::open(path).unwrap();
    let db = Arc::new(DB::open(store.clone()).await.unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let mutator = AutoCommitMutator::new(db.clone());
    let users = db.get_collection("Users").unwrap().unwrap().schema_arc();
    let mut ids = Vec::new();
    for i in 0..DOCUMENTS {
        let doc = Document::from_json_str(
            &format!(
                r#"{{"name": "user {i}", "age": {i}, "bio": "{}", "tags": ["t{i}", "x"]}}"#,
                "b".repeat(8 << 10)
            ),
            users.clone(),
        )
        .unwrap();
        ids.push(mutator.create("Users", doc).await.unwrap().doc_id);
    }
    let reads = read_all(&db, &ids).await;
    // Dropped, not closed: closing the database closes the store under it.
    drop(db);

    let mut txn = store.new_txn(false).await.unwrap();
    for (key, _) in raw(&store, b"s/parts/").await {
        txn.delete(&key).await.unwrap();
    }
    for (key, value) in raw(&store, b"d/d/").await {
        let doc =
            crdt::stored::document_from_storage(&value, users.clone(), &crdt::Crdts::default())
                .unwrap();
        txn.set(&key, &doc.to_cbor().unwrap()).await.unwrap();
    }
    txn.delete(&[b"s", DOCUMENT_FORMAT_KEY].concat())
        .await
        .unwrap();
    txn.commit().await.unwrap();
    store.close().await.unwrap();
    (ids, reads)
}

async fn assert_migrated(store: &RegolithStore) {
    let documents = raw(store, b"d/d/").await;
    assert_eq!(documents.len(), DOCUMENTS);
    assert!(documents
        .iter()
        .all(|(_, value)| StoredDocument::is_field_format(value)));
    assert_eq!(raw(store, b"s/parts/").await.len(), 1);
    assert!(raw(store, b"s/system/document_format/cursor/")
        .await
        .is_empty());
    assert_eq!(
        raw(store, &[b"s", DOCUMENT_FORMAT_KEY].concat()).await,
        vec![(
            [b"s", DOCUMENT_FORMAT_KEY].concat(),
            CURRENT_DOCUMENT_FORMAT.to_be_bytes().to_vec()
        )]
    );
}

/// Catalog reloads can repair indexes. The index guard must therefore run
/// even without a full open, and before interpreting the document stamp.
#[test]
#[mantra_macros::req_test("defra.storage.document_format")]
fn a_newer_index_refuses_catalog_loading_before_document_repair() {
    use db::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};

    workers::block_on(async {
        let future=CURRENT_INDEX_FORMAT+1;
        let refused=|error:db::Error| {
            assert!(matches!(error,db::Error::UnsupportedIndexFormat {stored:Some(stored), current:CURRENT_INDEX_FORMAT} if stored==future),"{error}");
        };
        for document in [CURRENT_DOCUMENT_FORMAT,CURRENT_DOCUMENT_FORMAT+1] {
            let store=RegolithStore::in_memory().unwrap();
            let db=Arc::new(DB::open(store.clone()).await.unwrap());
            db.add_collection(&defra_core::RequestContext::ambient(),SDL).await.unwrap();
            let txn=db.new_txn(false).await.unwrap();
            txn.systemstore().unwrap().set(INDEX_FORMAT_KEY,&future.to_be_bytes()).await.unwrap();
            txn.systemstore().unwrap().set(DOCUMENT_FORMAT_KEY,&document.to_be_bytes()).await.unwrap();
            txn.force_commit().await.unwrap();
            let before=raw(&store,b"").await;
            refused(db.load_collections().await.unwrap_err());
            refused(db.reload_cache().await.unwrap_err());
            drop(db);
            let Err(owned)=DB::open(store.clone()).await else { panic!("owned open accepted a future index") };
            refused(owned);
            let Err(shared)=DB::open_from_arc(Arc::new(store.clone())).await else { panic!("shared open accepted a future index") };
            refused(shared);
            assert_eq!(raw(&store,b"").await,before);
        }
    }).unwrap();
}

/// Make recovery observable: leave a missing part map and a saved cursor
/// pointing at the only document. Neither may change on a refused open.
#[test]
#[mantra_macros::req_test("defra.storage.document_format")]
fn newer_documents_refuse_open_before_recovery() {
    workers::block_on(async {
        let future = CURRENT_DOCUMENT_FORMAT + 1;
        for populated in [false, true] {
            let store = RegolithStore::in_memory().unwrap();
            let db = Arc::new(DB::open(store.clone()).await.unwrap());
            if populated {
                db.add_collection(&defra_core::RequestContext::ambient(), SDL).await.unwrap();
                let users = db.require_collection("Users").unwrap();
                let doc = Document::from_json_str(r#"{"name":"Alice", "age":21}"#, users.schema_arc()).unwrap();
                AutoCommitMutator::new(Arc::clone(&db)).create("Users",doc).await.unwrap();
                let parts = raw(&store, b"s/parts/").await;
                assert!(!parts.is_empty());
                let docs = raw(&store,b"d/d/").await;
                assert_eq!(docs.len(),1);
                let mut txn = store.new_txn(false).await.unwrap();
                for (key,_) in parts { txn.delete(&key).await.unwrap(); }
                let cursor = format!("s/system/document_format/cursor/{}",users.collection_id());
                txn.set(cursor.as_bytes(), &docs[0].0[1..]).await.unwrap();
                txn.commit().await.unwrap();
            }
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore().unwrap().set(DOCUMENT_FORMAT_KEY,&future.to_be_bytes()).await.unwrap();
            txn.force_commit().await.unwrap();
            let before = raw(&store,b"").await;
            for reload in [false, true] {
                let result = if reload { db.reload_cache().await } else { db.load_collections().await };
                assert!(matches!(result, Err(db::Error::UnsupportedDocumentFormat { stored, current: CURRENT_DOCUMENT_FORMAT }) if stored == future));
                assert_eq!(raw(&store,b"").await,before);
            }
            drop(db);
            for shared in [false, true] {
                let result = if shared { DB::open_from_arc(Arc::new(store.clone())).await } else { DB::open(store.clone()).await };
                assert!(matches!(result, Err(db::Error::UnsupportedDocumentFormat { stored, current: CURRENT_DOCUMENT_FORMAT }) if stored == future));
                assert_eq!(raw(&store,b"").await,before);
            }
        }
    }).unwrap();
}

#[test]
fn documents_written_before_part_ids_get_field_operands_and_read_the_same() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (ids, before) = legacy_store(dir.path()).await;
        let store = RegolithStore::open(dir.path()).unwrap();
        assert!(raw(&store, b"d/d/")
            .await
            .iter()
            .all(|(_, value)| !StoredDocument::is_field_format(value)));

        let db = Arc::new(DB::open(store.clone()).await.unwrap());
        assert_eq!(read_all(&db, &ids).await, before);
        drop(db);
        assert_migrated(&store).await;

        // Opening again changes nothing.
        let entries = raw(&store, b"").await;
        let db = Arc::new(DB::open(store.clone()).await.unwrap());
        assert_eq!(read_all(&db, &ids).await, before);
        drop(db);
        assert!(raw(&store, b"").await == entries);
    })
    .unwrap()
}

/// A store whose engine-retried transactions stop after `left` commits, as a
/// power cut would stop the open.
struct CutAfter {
    inner: RegolithStore,
    left: AtomicUsize,
}

impl Sealed for CutAfter {}

#[async_trait]
impl Store for CutAfter {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        if self
            .left
            .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_err()
        {
            return Err(RetryAttemptError::Storage(storage::Error::Other(
                "power cut".into(),
            )));
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> Result<()> {
        self.inner.close().await
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A power cut before each transaction the open commits: after the part IDs,
/// after each page, before the stamp. The next open finishes the migration
/// from the cursor, and every document reads as before.
#[test]
fn a_power_cut_between_any_two_pages_resumes_and_reads_the_same() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("legacy");
        let (ids, before) = legacy_store(&original).await;
        for left in 0.. {
            let path = dir.path().join(format!("cut-{left}"));
            copy_dir(&original, &path);
            let cut = CutAfter {
                inner: RegolithStore::open(&path).unwrap(),
                left: AtomicUsize::new(left),
            };
            let finished = match DB::open(cut).await {
                Ok(db) => {
                    db.close().await.unwrap();
                    true
                }
                Err(error) => {
                    assert!(error.to_string().contains("power cut"), "{error}");
                    false
                }
            };
            let store = RegolithStore::open(&path).unwrap();
            let db = Arc::new(DB::open(store.clone()).await.unwrap());
            assert_eq!(
                read_all(&db, &ids).await,
                before,
                "cut after {left} commits"
            );
            drop(db);
            assert_migrated(&store).await;
            store.close().await.unwrap();
            if finished {
                assert!(left > 3, "the open committed only {left} transactions");
                break;
            }
        }
    })
    .unwrap()
}

/// A whole value the field format would not read back the same (here a field
/// the schema does not have) is left whole, and still reads the same.
#[test]
fn a_document_that_would_read_differently_stays_whole() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (ids, _) = legacy_store(dir.path()).await;
        let store = RegolithStore::open(dir.path()).unwrap();
        let (key, value) = raw(&store, b"d/d/").await.remove(0);
        let scratch = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
        scratch
            .add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let users = scratch
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema_arc();
        let mut doc =
            crdt::stored::document_from_storage(&value, users, &crdt::Crdts::default()).unwrap();
        doc.set_unchecked("retired".to_string(), NormalValue::String("kept".into()));
        let whole = doc.to_cbor().unwrap();
        let mut txn = store.new_txn(false).await.unwrap();
        txn.set(&key, &whole).await.unwrap();
        txn.commit().await.unwrap();

        drop(DB::open(store.clone()).await.unwrap());
        let documents = raw(&store, b"d/d/").await;
        let (_, kept) = documents.iter().find(|(stored, _)| *stored == key).unwrap();
        assert_eq!(*kept, whole);
        assert_eq!(
            documents
                .iter()
                .filter(|(_, value)| StoredDocument::is_field_format(value))
                .count(),
            ids.len() - 1
        );
    })
    .unwrap()
}

const NOTE_SDL: &str = r#"type Note { name: String, meta: JSON @crdt(type: "json") }"#;

/// Recreate the pre-limit DFV1 value without going through today's document
/// encoder, operation admission, or state builder. Only the existing Note's
/// part IDs, original field bytes and root block are needed from setup.
async fn legacy_note(
    path: &Path,
    sdl: &str,
    edit: serde_json::Value,
) -> (RegolithStore, Vec<u8>, Vec<u8>) {
    #[derive(serde::Serialize)]
    struct LegacyFrontier {
        removes: [(); 0],
        entries: Vec<LegacyEntry>,
    }
    #[derive(serde::Serialize)]
    struct LegacyEntry {
        path: Vec<String>,
        block: Vec<u8>,
        priority: u64,
        edit: serde_json::Value,
        seen: Vec<Vec<u8>>,
    }

    let store = RegolithStore::open(path).unwrap();
    let db = Arc::new(DB::open(store.clone()).await.unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let schema = db.require_collection("Note").unwrap().schema_arc();
    let doc = Document::from_json_str(r#"{"name":"older","meta":{"a":1}}"#, schema).unwrap();
    AutoCommitMutator::new(db.clone())
        .create("Note", doc)
        .await
        .unwrap();
    drop(db);

    let (key, bytes) = raw(&store, b"d/d/").await.remove(0);
    let stored = StoredDocument::decode(&bytes).unwrap();
    let mut bytes = b"DFV\x01".to_vec();
    bytes.extend_from_slice(&(stored.fields.len() as u32).to_be_bytes());
    let mut legacy = Vec::new();
    for (id, part) in stored.fields {
        let (tag, priority, value) = if part.name == "meta" {
            let root = defra_core::json_crdt::Frontier::decode(&part.value)
                .unwrap()
                .entries()[0]
                .block
                .clone();
            let entries = vec![
                LegacyEntry {
                    path: vec![],
                    block: root.clone(),
                    priority: 1,
                    edit: serde_json::json!("map"),
                    seen: vec![],
                },
                LegacyEntry {
                    path: vec!["a".into()],
                    block: root.clone(),
                    priority: 1,
                    edit: serde_json::json!({"set": 1}),
                    seen: vec![],
                },
                LegacyEntry {
                    path: (0..129).map(|i| format!("k{i}")).collect(),
                    block: vec![7; 32],
                    priority: 2,
                    edit: edit.clone(),
                    seen: vec![root],
                },
            ];
            ciborium::into_writer(
                &LegacyFrontier {
                    removes: [],
                    entries,
                },
                &mut legacy,
            )
            .unwrap();
            (5, 2, legacy.as_slice())
        } else {
            assert_eq!(part.name, "name");
            (0, part.priority, part.value.as_slice())
        };
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.push(tag);
        bytes.extend_from_slice(&priority.to_be_bytes());
        for data in [part.name.as_bytes(), value] {
            bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
            bytes.extend_from_slice(data);
        }
    }
    let mut txn = store.new_txn(false).await.unwrap();
    txn.set(&key, &bytes).await.unwrap();
    txn.commit().await.unwrap();
    store.close().await.unwrap();
    drop(store);
    (RegolithStore::open(path).unwrap(), key, legacy)
}

async fn note_runner(store: RegolithStore) -> query::QueryRunner {
    let db = Arc::new(DB::open(store).await.unwrap());
    query::QueryRunner::with_arc_registry_and_provider(
        db::LensedAutoCommitFetcher::new(db.clone()),
        db::DbCollectionProvider::new_arc(db.clone()),
        Arc::new(db::DbTransactionRegistry::new(db.clone())),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(db)))
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_legacy_noop_json_delete_keeps_the_collection_readable_and_writable() {
    use query::{QueryExecutor, QueryRequest};
    use serde_json::json;

    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (store, _, _) = legacy_note(dir.path(), NOTE_SDL, json!("del")).await;
        let runner = note_runner(store).await;
        for (request, expected) in [
            (
                r#"{ Note { name meta } }"#,
                json!({"Note": [{"name": "older", "meta": {"a": 1}}]}),
            ),
            (
                r#"mutation { add_Note(input: {name: "other", meta: {a: 2}}) { name } }"#,
                json!({"add_Note": [{"name": "other"}]}),
            ),
            (
                r#"{ Note(filter: {name: {_eq: "other"}}) { name meta } }"#,
                json!({"Note": [{"name": "other", "meta": {"a": 2}}]}),
            ),
            (
                r#"mutation { update_Note(filter: {name: {_eq: "older"}}, input: {name: "kept"}) { name meta } }"#,
                json!({"update_Note": [{"name": "kept", "meta": {"a": 1}}]}),
            ),
            (
                r#"mutation { update_Note(filter: {name: {_eq: "kept"}}, input: {set: {meta: {b: 2}}}) { name meta } }"#,
                json!({"update_Note": [{"name": "kept", "meta": {"a": 1, "b": 2}}]}),
            ),
        ] {
            let result = runner.execute(QueryRequest::new(request)).await;
            assert!(!result.has_errors(), "{request}: {:?}", result.errors);
            assert_eq!(result.data, Some(expected), "{request}");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_legacy_indexed_json_document_can_be_deleted_after_reopen() {
    use query::{QueryExecutor, QueryRequest};
    use serde_json::json;

    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let sdl =
            r#"type Note { name: String, meta: JSON @crdt(type: "json") @index(unique: true) }"#;
        let (store, _, _) = legacy_note(dir.path(), sdl, json!({"set": 9})).await;
        let runner = note_runner(store).await;
        for (request, expected) in [
            (
                r#"mutation { delete_Note(filter: {name: {_eq: "older"}}) { name } }"#,
                json!({"delete_Note": [{"name": "older"}]}),
            ),
            ("{ Note { name } }", json!({"Note": []})),
            (
                r#"mutation { add_Note(input: {name: "new", meta: {a: 1}}) { name } }"#,
                json!({"add_Note": [{"name": "new"}]}),
            ),
        ] {
            let result = runner.execute(QueryRequest::new(request)).await;
            assert!(!result.has_errors(), "{request}: {:?}", result.errors);
            assert_eq!(result.data, Some(expected), "{request}");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_legacy_deep_json_value_is_isolated_and_can_be_replaced() {
    use query::{QueryExecutor, QueryRequest};
    use serde_json::json;

    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (store, key, legacy) = legacy_note(dir.path(), NOTE_SDL, json!({"set": 9})).await;
        let runner = note_runner(store.clone()).await;
        for (request, expected) in [
            ("{ Note { name } }", json!({"Note": [{"name": "older"}]})),
            (r#"mutation { add_Note(input: {name: "other", meta: {a: 2}}) { name } }"#, json!({"add_Note": [{"name": "other"}]})),
            (r#"{ Note(filter: {name: {_eq: "other"}}) { name meta } }"#, json!({"Note": [{"name": "other", "meta": {"a": 2}}]})),
            (r#"mutation { update_Note(filter: {name: {_eq: "older"}}, input: {name: "kept"}) { name } }"#, json!({"update_Note": [{"name": "kept"}]})),
        ] {
            let result = runner.execute(QueryRequest::new(request)).await;
            assert_eq!(result.data, Some(expected), "{request}: {:?}", result.errors);
        }
        for request in [
            r#"{ Note(filter: {name: {_eq: "kept"}}) { meta } }"#,
            r#"{ Note(filter: {_or: [{_alias: {j: {_neq: null}}}]}) { j: meta } }"#,
            r#"{ Note(filter: {_and: [{_alias: {j: {_neq: null}}}]}) { j: meta } }"#,
            r#"mutation { update_Note(filter: {name: {_eq: "kept"}}, input: {set: {meta: {b: 2}}}) { name } }"#,
        ] {
            let result = runner.execute(QueryRequest::new(request)).await;
            assert!(result.errors.iter().any(|e| e.message.contains("stored JSON exceeds 128 containers; replace the whole field")), "{request}: {:?}", result.errors);
        }

        // Neither the unrelated update nor a failed patch changed even the
        // bytes of the opaque field, including its concurrent edit metadata.
        let bytes = store.new_txn(true).await.unwrap().get(&key).await.unwrap().unwrap();
        let stored = StoredDocument::decode(&bytes).unwrap();
        assert_eq!(stored.fields.values().find(|field| field.name == "meta").unwrap().value, legacy);

        for (request, expected) in [
            (r#"mutation { update_Note(filter: {name: {_eq: "kept"}}, input: {meta: {fixed: 3}}) { name meta } }"#, json!({"update_Note": [{"name": "kept", "meta": {"fixed": 3}}]})),
            (r#"mutation { update_Note(filter: {name: {_eq: "kept"}}, input: {set: {meta: {b: 2}}}) { meta } }"#, json!({"update_Note": [{"meta": {"fixed": 3, "b": 2}}]})),
            (r#"{ Note(filter: {name: {_eq: "kept"}}) { meta } }"#, json!({"Note": [{"meta": {"fixed": 3, "b": 2}}]})),
        ] {
            let result = runner.execute(QueryRequest::new(request)).await;
            assert_eq!(result.data, Some(expected), "{request}: {:?}", result.errors);
        }
    }).unwrap();
}
