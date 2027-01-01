//! A Blob value cut into pieces reads back through GraphQL, whole or by range,
//! and a read that does not answer its bytes touches no piece.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::fetcher::{BlobHeld, BlobMissing, BlobRequest, BlobSource, DocFetcher};
use query::{QueryExecutor, QueryLimits, QueryRequest};
use serde_json::Value;
use storage::corekv::{IterOptions, Iterator as _, Store};

use crate::common::fixture::make_test_db_with_bus;

pub(crate) const SDL: &str = "type Recording { title: String audio: Blob }";
/// Past the inline limit, so the value is cut.
pub(crate) const LARGE: usize = 200 * 1024;

/// `len` deterministic, varied bytes, so the cutter finds boundaries in them.
pub(crate) fn bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

async fn node(cap: u64) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let runner = Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )))
        .with_query_limits(QueryLimits {
            max_blob_response_bytes: cap,
            ..QueryLimits::default()
        }),
    );
    (db, runner)
}

/// The data and the error messages `request` answers.
pub(crate) async fn run(executor: &dyn QueryExecutor, request: &str) -> (Value, Vec<String>) {
    let response = executor
        .execute_prepared(QueryRequest::new(request), None)
        .await;
    let errors = response.errors.iter().map(|e| e.message.clone()).collect();
    (serde_json::to_value(&response.data).unwrap(), errors)
}

async fn add(executor: &dyn QueryExecutor, title: &str, audio: &[u8]) {
    let request = format!(
        r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{}"}}) {{ _docID }} }}"#,
        STANDARD.encode(audio)
    );
    let (_, errors) = run(executor, &request).await;
    assert!(errors.is_empty(), "{errors:?}");
}

/// Deletes every stored key that begins with `prefix`: `f` for pieces, `l`
/// for piece lists. Answers how many there were.
async fn drop_keys(db: &Arc<DB>, prefix: &[u8]) -> usize {
    let mut txn = db.store().new_txn(false).await.unwrap();
    let mut keys = Vec::new();
    {
        let mut iterator = txn
            .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
            .await
            .unwrap();
        while let Some(pair) = iterator.next().await.unwrap() {
            keys.push(pair.key);
        }
    }
    for key in &keys {
        txn.delete(key).await.unwrap();
    }
    txn.commit().await.unwrap();
    keys.len()
}

pub(crate) fn decoded(value: &Value) -> Vec<u8> {
    STANDARD
        .decode(value.as_str().expect("bytes answer a string"))
        .unwrap()
}

#[test]
fn a_cut_value_reads_back_whole() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { size bytes } } }").await;

        assert!(errors.is_empty(), "{errors:?}");
        let audio_value = &data["Recording"][0]["audio"];
        assert_eq!(audio_value["size"], 204800);
        assert_eq!(decoded(&audio_value["bytes"]), audio);
    })
    .unwrap()
}

#[test]
fn a_mutation_answers_the_bytes_it_cut() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        let request = format!(
            r#"mutation {{ add_Recording(input: {{title: "talk", audio: "{}"}}) {{ audio {{ bytes }} }} }}"#,
            STANDARD.encode(&audio)
        );

        let (data, errors) = run(executor.as_ref(), &request).await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["add_Recording"][0]["audio"]["bytes"]), audio);
    })
    .unwrap()
}

/// A node prepares a request before it runs it, and a prepared write reads its
/// answer inside its own transaction.
#[test]
fn a_prepared_mutation_answers_the_bytes_it_wrote_and_the_ones_it_left() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        let create = format!(
            r#"mutation {{ add_Recording(input: {{title: "talk", audio: "{}"}}) {{ audio {{ local bytes }} }} }}"#,
            STANDARD.encode(&audio)
        );
        let writes = [
            ("add_Recording", create.as_str()),
            (
                "update_Recording",
                r#"mutation { update_Recording(filter: {title: {_eq: "talk"}}, input: {title: "speech"}) { audio { local bytes } } }"#,
            ),
            (
                "delete_Recording",
                r#"mutation { delete_Recording(filter: {title: {_eq: "speech"}}) { audio { local bytes } } }"#,
            ),
        ];
        for (name, request) in writes {
            let response = executor.execute(QueryRequest::new(request)).await;

            assert!(response.errors.is_empty(), "{name}: {:?}", response.errors);
            let data = serde_json::to_value(&response.data).unwrap();
            let read = &data[name][0]["audio"];
            assert_eq!(read["local"], true, "{name}");
            assert_eq!(decoded(&read["bytes"]), audio, "{name}");
        }
    })
    .unwrap()
}

#[test]
fn a_range_reads_across_pieces_and_to_the_end() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 1000, length: 150000) } } }",
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            decoded(&data["Recording"][0]["audio"]["bytes"]),
            audio[1000..151000]
        );

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 204790, length: 100) } } }",
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            decoded(&data["Recording"][0]["audio"]["bytes"]),
            audio[204790..]
        );
    })
    .unwrap()
}

#[test]
fn two_ranges_of_one_field_answer_their_own_bytes() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { a: audio { bytes(offset: 0, length: 4) } b: audio { bytes(offset: 100000, length: 4) } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let row = &data["Recording"][0];
        assert_eq!(decoded(&row["a"]["bytes"]), audio[0..4]);
        assert_eq!(decoded(&row["b"]["bytes"]), audio[100000..100004]);
    })
    .unwrap()
}

#[test]
fn a_read_without_bytes_touches_no_piece() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        assert!(drop_keys(&db, b"f").await > 0);
        assert!(drop_keys(&db, b"l").await > 0);

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { hash size } } }").await;

        assert!(errors.is_empty(), "{errors:?}");
        let audio_value = &data["Recording"][0]["audio"];
        assert!(audio_value["hash"].is_string(), "{audio_value}");
        assert_eq!(audio_value["size"], 204800);
    })
    .unwrap()
}

#[test]
fn a_row_the_filter_rejects_reads_no_piece() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        add(executor.as_ref(), "gone", &bytes(LARGE)).await;
        drop_keys(&db, b"f").await;
        drop_keys(&db, b"l").await;
        let kept = bytes(LARGE + 1);
        add(executor.as_ref(), "kept", &kept).await;

        let (data, errors) = run(
            executor.as_ref(),
            r#"{ Recording(filter: {title: {_eq: "kept"}}) { audio { bytes } } }"#,
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(data["Recording"].as_array().unwrap().len(), 1);
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), kept);
    })
    .unwrap()
}

#[test]
fn a_whole_read_over_the_cap_is_refused_before_any_piece() {
    workers::block_on(async {
        let (db, executor) = node(1000).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        drop_keys(&db, b"f").await;
        drop_keys(&db, b"l").await;

        let (_, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].starts_with(
                "bytes response size exceeds the cap. Field: Recording.audio, Size: 204800, Cap: 1000"
            ),
            "{}",
            errors[0]
        );
    })
    .unwrap()
}

#[test]
fn a_missing_piece_list_is_an_error_naming_the_field() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        drop_keys(&db, b"l").await;

        let (_, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        assert!(
            errors.iter().any(|e| e.contains("Recording.audio")),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
fn an_update_to_a_small_value_reads_the_small_value() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        let (_data, errors) = run(
            executor.as_ref(),
            r#"mutation { update_Recording(filter: {title: {_eq: "talk"}}, input: {audio: "aGVsbG8="}) { _docID } }"#,
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            data["Recording"][0]["audio"]["bytes"].as_str(),
            Some("aGVsbG8=")
        );
    })
    .unwrap()
}

const RELATION_SDL: &str = "\
    type Recording { title: String audio: Blob albums: [Album] }
    type Album { title: String cover: Blob recording: Recording }";

async fn related_node(cap: u64) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), RELATION_SDL)
        .await
        .unwrap();
    let runner = Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )))
        .with_query_limits(QueryLimits {
            max_blob_response_bytes: cap,
            ..QueryLimits::default()
        }),
    );
    (db, runner)
}

pub(crate) async fn add_recording(
    executor: &dyn QueryExecutor,
    title: &str,
    audio: &[u8],
) -> String {
    let request = format!(
        r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{}"}}) {{ _docID }} }}"#,
        STANDARD.encode(audio)
    );
    let (data, errors) = run(executor, &request).await;
    assert!(errors.is_empty(), "{errors:?}");
    data["add_Recording"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn add_album(
    executor: &dyn QueryExecutor,
    title: &str,
    cover: &[u8],
    recording: &str,
) -> String {
    let request = format!(
        r#"mutation {{ add_Album(input: {{title: "{title}", cover: "{}", recording: "{recording}"}}) {{ _docID }} }}"#,
        STANDARD.encode(cover)
    );
    let (data, errors) = run(executor, &request).await;
    assert!(errors.is_empty(), "{errors:?}");
    data["add_Album"][0]["_docID"].as_str().unwrap().to_string()
}

#[test]
fn a_parent_reads_its_childs_cut_value_whole() {
    workers::block_on(async {
        let (_, executor) = related_node(0).await;
        let recording = add_recording(executor.as_ref(), "talk", b"small").await;
        let cover = bytes(LARGE);
        add_album(executor.as_ref(), "live", &cover, &recording).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { albums { cover { size bytes } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let value = &data["Recording"][0]["albums"][0]["cover"];
        assert_eq!(value["size"], 204800);
        assert_eq!(decoded(&value["bytes"]), cover);
    })
    .unwrap()
}

#[test]
fn a_child_dropped_by_the_limit_reads_no_piece() {
    workers::block_on(async {
        let (db, executor) = related_node(0).await;
        let recording = add_recording(executor.as_ref(), "talk", b"small").await;
        let broken = bytes(LARGE + 1);
        add_album(executor.as_ref(), "zzz", &broken, &recording).await;
        drop_keys(&db, b"f").await;
        drop_keys(&db, b"l").await;
        let kept = bytes(LARGE);
        add_album(executor.as_ref(), "aaa", &kept, &recording).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { albums(order: {title: ASC}, limit: 1) { title cover { bytes } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let albums = data["Recording"][0]["albums"].as_array().unwrap();
        assert_eq!(albums.len(), 1);
        assert_eq!(albums[0]["title"], "aaa");
        assert_eq!(decoded(&albums[0]["cover"]["bytes"]), kept);
    })
    .unwrap()
}

#[test]
fn a_range_through_a_relation_reads_only_that_range() {
    workers::block_on(async {
        let (_, executor) = related_node(0).await;
        let recording = add_recording(executor.as_ref(), "talk", b"small").await;
        let cover = bytes(LARGE);
        add_album(executor.as_ref(), "live", &cover, &recording).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { albums { cover { bytes(offset: 1000, length: 50) } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            decoded(&data["Recording"][0]["albums"][0]["cover"]["bytes"]),
            cover[1000..1050]
        );
    })
    .unwrap()
}

#[test]
fn a_group_reads_a_cut_value_by_range() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording(groupBy: [title]) { title GROUP { title audio { bytes(offset: 10, length: 20) } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let group = &data["Recording"][0]["GROUP"][0]["audio"]["bytes"];
        assert_eq!(decoded(group), audio[10..30]);
    })
    .unwrap()
}

#[test]
fn a_group_answers_each_range_asked_of_one_cut_value() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording(groupBy: [title]) { title GROUP { \
                head: audio { bytes(offset: 0, length: 5) } \
                tail: audio { size bytes(offset: 204790) } \
                none: audio { bytes(offset: 7, length: 0) } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let row = &data["Recording"][0]["GROUP"][0];
        assert_eq!(decoded(&row["head"]["bytes"]), audio[..5]);
        assert_eq!(decoded(&row["tail"]["bytes"]), audio[204790..]);
        assert_eq!(row["tail"]["size"], 204800);
        assert_eq!(row["none"]["bytes"], "");
    })
    .unwrap()
}

#[test]
fn no_bytes_are_answered_without_the_piece_list() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        add(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert_eq!(drop_keys(&db, b"l").await, 1);

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 7, length: 0) } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(data["Recording"][0]["audio"]["bytes"], "");
    })
    .unwrap()
}

#[test]
fn a_read_at_a_commit_counts_its_bytes_toward_the_result_memory() {
    workers::block_on(async {
        let (_, executor) = node(0).await;
        add(executor.as_ref(), "talk", &bytes(LARGE)).await;
        let (data, errors) = run(executor.as_ref(), "{ Recording { _version { cid } } }").await;
        assert!(errors.is_empty(), "{errors:?}");
        let cid = data["Recording"][0]["_version"][0]["cid"].as_str().unwrap();
        let request = format!(r#"{{ Recording(cid: "{cid}") {{ audio {{ bytes }} }} }}"#);

        for (memory, refused) in [(LARGE, true), (4 * LARGE, false)] {
            let context = RequestContext::ambient().with_result_memory_bytes(memory);
            let response = executor
                .execute_prepared(QueryRequest::new(&request).with_context(context), None)
                .await;
            assert_eq!(response.has_errors(), refused, "{:?}", response.errors);
        }
    })
    .unwrap()
}

fn view_sdl(name: &str, mode: &str) -> String {
    format!("type {name} @storage(mode: {mode}) {{ title: String audio: Blob }}")
}

async fn add_cut_view(database: &Arc<DB>, name: &str, mode: &str) {
    let source = query::parse_query_with_limits(
        "query { Recording { title audio { hash size bytes } } }",
        None,
        QueryLimits::default(),
    )
    .unwrap()
    .remove(0);
    let mut view =
        query::parse_sdl_with_known_collections(&view_sdl(name, mode), Default::default())
            .unwrap()
            .remove(0);
    view.query = Some(schema::QuerySource::new(query::select_to_go_json(&source)));
    database
        .create_view_collections_as(&RequestContext::ambient(), vec![view], None, None)
        .await
        .expect("store the view");
    if mode != "OnDemand" {
        database
            .refresh_views(db::CollectionSelector::with_names(vec![name.to_string()]))
            .await
            .expect("materialize the view");
    }
}

#[test]
fn a_view_over_a_cut_value_answers_its_bytes_each_read() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        for (name, mode) in [
            ("LazyView", "OnDemand"),
            ("CachedView", "Dagless"),
            ("StoredView", "Materialized"),
        ] {
            add_cut_view(&db, name, mode).await;
            for _ in 0..2 {
                let (data, errors) = run(
                    executor.as_ref(),
                    &format!("{{ {name} {{ audio {{ size bytes }} }} }}"),
                )
                .await;
                assert!(errors.is_empty(), "{errors:?}");
                let value = &data[name][0]["audio"];
                assert_eq!(value["size"], 204800);
                assert_eq!(decoded(&value["bytes"]), audio);
            }
        }
    })
    .unwrap()
}

#[test]
fn a_json_object_shaped_like_a_placeholder_comes_back_unchanged() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(
            &RequestContext::ambient(),
            "type Note { meta: JSON }",
        )
        .await
        .unwrap();
        let executor = Arc::new(query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        ))));
        let request = r#"mutation { add_Note(input: {meta: {other: {root: "x", start: 0, end: 1, field: "C.f"}}}) { _docID } }"#;
        let (_, errors) = run(executor.as_ref(), request).await;
        assert!(errors.is_empty(), "{errors:?}");

        let (data, errors) = run(executor.as_ref(), "{ Note { meta } }").await;

        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            data["Note"][0]["meta"],
            serde_json::json!({"other": {"root": "x", "start": 0, "end": 1, "field": "C.f"}})
        );
    })
    .unwrap()
}

/// The list root of `doc_id`'s `audio` value, from its ownership record.
pub(crate) async fn owned_root(db: &Arc<DB>, doc_id: &str) -> defra_core::ListRoot {
    let prefix = b"s/blob/owner/".to_vec();
    let txn = db.store().new_txn(false).await.unwrap();
    let mut keys = Vec::new();
    {
        let mut iterator = txn
            .iterator(IterOptions::new().with_prefix(prefix.clone()))
            .await
            .unwrap();
        while let Some(pair) = iterator.next().await.unwrap() {
            if pair.key.ends_with(doc_id.as_bytes()) {
                keys.push(pair.key);
            }
        }
    }
    txn.discard();
    assert_eq!(keys.len(), 1, "one ownership record for {doc_id}");
    let rest = &keys[0][prefix.len()..];
    let slash = rest
        .iter()
        .position(|&byte| byte == b'/')
        .expect("the root is followed by the document");
    let root = std::str::from_utf8(&rest[..slash]).unwrap();
    let cid = cid::Cid::try_from(root).expect("the root is a CID");
    defra_core::ListRoot::from_cid(&cid).expect("the root is a list root")
}

#[test]
fn a_value_fetched_in_part_answers_the_ranges_it_has() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        let root = owned_root(&db, &id).await;
        assert_eq!(disown(&db, &id).await, 1);
        let store = db.piece_store();
        let list = store.get_list(root).await.unwrap().unwrap();
        assert!(list.len() > 1);
        let ranged = "{ Recording { audio { bytes(offset: 10, length: 20) } } }";
        let whole = "{ Recording { audio { bytes } } }";

        store.put_list_for(&id, &list).await.unwrap();
        let (_, errors) = run(executor.as_ref(), ranged).await;
        assert!(
            errors.iter().any(|e| e.contains("not available offline")),
            "{errors:?}"
        );

        let first = list.entries()[0].hash();
        let piece = store.get(first).await.unwrap().unwrap();
        store.put_piece_for(&id, root, first, &piece).await.unwrap();
        let (data, errors) = run(executor.as_ref(), ranged).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            decoded(&data["Recording"][0]["audio"]["bytes"]),
            audio[10..30]
        );
        let (_, errors) = run(executor.as_ref(), whole).await;
        assert!(
            errors.iter().any(|e| e.contains("not available offline")),
            "{errors:?}"
        );

        for entry in &list.entries()[1..] {
            let piece = store.get(entry.hash()).await.unwrap().unwrap();
            store
                .put_piece_for(&id, root, entry.hash(), &piece)
                .await
                .unwrap();
        }
        let (data, errors) = run(executor.as_ref(), whole).await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), audio);
    })
    .unwrap()
}

#[test]
fn a_piece_fetched_for_one_document_is_not_anothers() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        let first = add_recording(executor.as_ref(), "first", &audio).await;
        let second = add_recording(executor.as_ref(), "second", &audio).await;
        let root = owned_root(&db, &first).await;
        assert_eq!(disown(&db, &first).await, 1);
        assert_eq!(disown(&db, &second).await, 1);
        let store = db.piece_store();
        let list = store.get_list(root).await.unwrap().unwrap();

        store.put_list_for(&first, &list).await.unwrap();
        for entry in list.entries() {
            let piece = store.get(entry.hash()).await.unwrap().unwrap();
            store
                .put_piece_for(&first, root, entry.hash(), &piece)
                .await
                .unwrap();
        }

        let (data, errors) = run(
            executor.as_ref(),
            r#"{ Recording(filter: {title: {_eq: "first"}}) { audio { bytes } } }"#,
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), audio);

        let (_, errors) = run(
            executor.as_ref(),
            r#"{ Recording(filter: {title: {_eq: "second"}}) { audio { bytes } } }"#,
        )
        .await;
        assert!(
            errors
                .iter()
                .any(|e| e.contains("not available offline. Field: Recording.audio")),
            "{errors:?}"
        );
    })
    .unwrap()
}

/// The ownership record of `doc_id`, for every root, is deleted.
pub(crate) async fn disown(db: &Arc<DB>, doc_id: &str) -> usize {
    let mut txn = db.store().new_txn(false).await.unwrap();
    let mut keys = Vec::new();
    {
        let mut iterator = txn
            .iterator(IterOptions::new().with_prefix(b"s/blob/owner/".to_vec()))
            .await
            .unwrap();
        while let Some(pair) = iterator.next().await.unwrap() {
            if pair.key.ends_with(doc_id.as_bytes()) {
                keys.push(pair.key);
            }
        }
    }
    for key in &keys {
        txn.delete(key).await.unwrap();
    }
    txn.commit().await.unwrap();
    keys.len()
}

#[test]
fn a_document_does_not_read_the_pieces_of_another_one() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        let first = add_recording(executor.as_ref(), "first", &audio).await;
        add_recording(executor.as_ref(), "second", &audio).await;
        assert_eq!(disown(&db, &first).await, 1);

        for selection in ["bytes", "bytes(offset: 10, length: 20)"] {
            let request = format!(
                r#"{{ Recording(filter: {{title: {{_eq: "first"}}}}) {{ audio {{ size {selection} }} }} }}"#
            );
            let (data, errors) = run(executor.as_ref(), &request).await;
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains("not available offline. Field: Recording.audio")),
                "{errors:?}"
            );
            assert!(!data.to_string().contains(&STANDARD.encode(&audio[10..30])));
        }

        let (data, errors) = run(
            executor.as_ref(),
            r#"{ Recording(filter: {title: {_eq: "second"}}) { audio { bytes } } }"#,
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), audio);
    })
    .unwrap()
}

#[test]
fn a_missing_piece_is_not_available_offline() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        add(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert!(drop_keys(&db, b"f").await > 0);

        let (_, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;
        assert!(
            errors
                .iter()
                .any(|e| e.contains("not available offline. Field: Recording.audio")),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
fn bytes_the_store_lost_are_named_so_they_can_be_fetched_again() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        let root = owned_root(&db, &id).await;
        let store = db.piece_store();
        let list = store.get_list(root).await.unwrap().unwrap();
        let first = list.entries()[0].hash();
        let piece = store.get(first).await.unwrap().unwrap();
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let head = BlobRequest {
            doc_id: id.clone(),
            source: BlobSource::Clear(root),
            offset: 10,
            len: 20,
        };

        assert!(drop_keys(&db, b"f").await > 0);
        assert_eq!(
            fetcher.blob_bytes(&head).await.unwrap(),
            BlobHeld::NotHere(BlobMissing::Pieces(vec![0]))
        );
        store.put_piece_for(&id, root, first, &piece).await.unwrap();
        assert_eq!(
            fetcher.blob_bytes(&head).await.unwrap(),
            BlobHeld::Here(audio[10..30].to_vec())
        );

        assert!(drop_keys(&db, b"l").await > 0);
        assert_eq!(
            fetcher.blob_bytes(&head).await.unwrap(),
            BlobHeld::NotHere(BlobMissing::List)
        );
    })
    .unwrap()
}

#[test]
fn hash_and_size_of_a_value_that_is_not_here_still_answer() {
    workers::block_on(async {
        let (db, executor) = node(0).await;
        let id = add_recording(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert_eq!(disown(&db, &id).await, 1);

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { hash size } } }").await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(data["Recording"][0]["audio"]["size"], 204800);
    })
    .unwrap()
}
