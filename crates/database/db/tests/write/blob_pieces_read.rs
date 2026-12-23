//! A Blob value cut into pieces reads back through GraphQL, whole or by range,
//! and a read that does not answer its bytes touches no piece.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryLimits, QueryRequest};
use serde_json::Value;
use storage::corekv::{IterOptions, Iterator as _, Store};

use crate::common::fixture::make_test_db_with_bus;

const SDL: &str = "type Recording { title: String audio: Blob }";
/// Past the inline limit, so the value is cut.
const LARGE: usize = 200 * 1024;

/// `len` deterministic, varied bytes, so the cutter finds boundaries in them.
fn bytes(len: usize) -> Vec<u8> {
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
async fn run(executor: &dyn QueryExecutor, request: &str) -> (Value, Vec<String>) {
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

fn decoded(value: &Value) -> Vec<u8> {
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
