//! A Blob value cut over sealed bytes reads back through GraphQL, whole and
//! by range, without ever answering the seal text or the key.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use db::read::blob_version::VersionOnly;
use db::{
    BlobSeekReader, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryLimits, QueryRequest};
use serde_json::Value;
use storage::corekv::{IterOptions, Iterator as _, Store};

use super::blob_pieces_read::disown;
use super::blob_reader::{reader, rest_of};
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

/// A database whose KMS answers the keys `encrypt: true` mints.
async fn node(sdl: &str, cap: u64) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.set_kms(Arc::new(super::kms::CountingKms::default()));
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let runner = Arc::new(
        query::QueryRunner::with_arc_registry_and_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
            Arc::new(DbTransactionRegistry::new(db.clone())),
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

/// The data and the error messages `request` answers, resolving every input
/// an attempt asks for outside it, as a node does.
async fn run(executor: &dyn QueryExecutor, request: &str) -> (Value, Vec<String>) {
    let request = QueryRequest::new(request);
    let mut prepared = executor.prepare_request(&request).await.unwrap();
    let response = loop {
        let response = executor
            .execute_prepared(request.clone(), prepared.clone())
            .await;
        let Some(input) = response.retry_input().cloned() else {
            break response;
        };
        prepared = executor
            .resolve_retry_input(&request, prepared.clone(), &input)
            .await
            .unwrap();
    };
    let errors = response.errors.iter().map(|e| e.message.clone()).collect();
    (serde_json::to_value(&response.data).unwrap(), errors)
}

async fn add(executor: &dyn QueryExecutor, title: &str, audio: &[u8]) {
    let request = format!(
        r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{}"}}, encrypt: true) {{ _docID }} }}"#,
        STANDARD.encode(audio)
    );
    let (_, errors) = run(executor, &request).await;
    assert!(errors.is_empty(), "{errors:?}");
}

/// Deletes every stored key that begins with `prefix`: `f` for pieces, `l`
/// for piece lists, `k` for seal keys. Answers how many there were.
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
fn a_sealed_value_reads_back_whole() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 0).await;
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
fn a_node_without_peers_names_the_version_of_a_sealed_value() {
    workers::block_on(async {
        let (db, executor) = node(SDL, 0).await;
        add(executor.as_ref(), "talk", &bytes(LARGE)).await;
        let (rows, _) = run(executor.as_ref(), "{ Recording { _docID } }").await;
        let id = rows["Recording"][0]["_docID"].as_str().unwrap().to_owned();
        assert_eq!(disown(&db, &id).await, 1);
        db.set_blob_supply(VersionOnly::new(&db));

        let (_, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        let commits = format!(
            r#"{{ _commits(docID: "{id}", filter: {{fieldName: {{_eq: "audio"}}}}) {{ cid }} }}"#
        );
        let (commits, _) = run(executor.as_ref(), &commits).await;
        let cid = commits["_commits"][0]["cid"].as_str().unwrap();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].ends_with(&format!("Field: Recording.audio, Version: {cid}")),
            "{errors:?}"
        );
    })
    .unwrap()
}

#[test]
fn a_range_of_a_sealed_value_reads_its_plain_bytes() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 0).await;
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
    })
    .unwrap()
}

#[test]
fn two_ranges_of_one_sealed_field_answer_their_own_bytes() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 0).await;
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

async fn sealed_reader(db: &Arc<DB>, id: &str) -> BlobSeekReader {
    BlobSeekReader::new(reader(db, &rest_of(db), id).await)
}

#[test]
fn a_reader_of_a_sealed_value_answers_steps_of_any_size() {
    workers::block_on(async {
        let (db, executor) = node(SDL, u64::MAX).await;
        let plain = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &plain).await;
        let mut reader = sealed_reader(&db, &id).await;

        for step in [5000, 65_508, 65_536, 150_000, u64::MAX] {
            reader.seek(0);
            let mut got = Vec::new();
            loop {
                let read = reader.read(step).await.unwrap();
                let wanted = step.min((LARGE - got.len()) as u64);
                assert_eq!(read.len() as u64, wanted, "step {step} at {}", got.len());
                if read.is_empty() {
                    break;
                }
                got.extend(read);
            }
            assert!(got == plain, "step {step}");
        }

        reader.seek(60_000);
        assert!(reader.read(100).await.unwrap() == plain[60_000..60_100]);
        for at in [65_000, 60_050, 10, 199_000, 60_100] {
            reader.seek(at as u64);
            assert!(
                reader.read(1000).await.unwrap() == plain[at..at + 1000],
                "{at}"
            );
        }
    })
    .unwrap();
}

#[test]
fn a_reader_opens_a_sealed_block_once() {
    workers::block_on(async {
        let (db, executor) = node(SDL, u64::MAX).await;
        let plain = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &plain).await;
        let mut reader = sealed_reader(&db, &id).await;
        assert!(reader.read(10).await.unwrap() == plain[..10]);

        let pieces = storage::stores::piece_keys::piece_key(&[]);
        assert!(drop_keys(&db, &pieces).await > 0);

        assert!(reader.read(65_498).await.unwrap() == plain[10..65_508]);
        assert!(reader.read(1).await.is_err());
    })
    .unwrap();
}

const RELATION_SDL: &str = "\
    type Recording { title: String audio: Blob albums: [Album] }
    type Album { title: String cover: Blob recording: Recording }";

async fn add_recording(executor: &dyn QueryExecutor, title: &str, audio: &[u8]) -> String {
    let request = format!(
        r#"mutation {{ add_Recording(input: {{title: "{title}", audio: "{}"}}, encrypt: true) {{ _docID }} }}"#,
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
        r#"mutation {{ add_Album(input: {{title: "{title}", cover: "{}", recording: "{recording}"}}, encrypt: true) {{ _docID }} }}"#,
        STANDARD.encode(cover)
    );
    let (data, errors) = run(executor, &request).await;
    assert!(errors.is_empty(), "{errors:?}");
    data["add_Album"][0]["_docID"].as_str().unwrap().to_string()
}

#[test]
fn a_sealed_range_through_a_relation_reads_only_that_range() {
    workers::block_on(async {
        let (_, executor) = node(RELATION_SDL, 0).await;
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
fn a_sealed_group_answers_a_range_of_its_value() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording(groupBy: [title]) { title GROUP { title audio { bytes(offset: 10, length: 20) } } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let bytes = &data["Recording"][0]["GROUP"][0]["audio"]["bytes"];
        assert_eq!(decoded(bytes), audio[10..30]);
    })
    .unwrap()
}

#[test]
fn the_response_text_never_names_the_seal_or_the_key() {
    workers::block_on(async {
        let (db, executor) = node(SDL, 0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { audio { hash size bytes(offset: 0, length: 16) } } }",
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            decoded(&data["Recording"][0]["audio"]["bytes"]),
            audio[..16]
        );
        let text = data.to_string();
        assert!(!text.contains("sealed"), "{text}");
        let keys = {
            let txn = db.store().new_txn(true).await.unwrap();
            let mut iterator = txn
                .iterator(IterOptions::new().with_prefix(b"k".to_vec()))
                .await
                .unwrap();
            let mut keys = Vec::new();
            while let Some(pair) = iterator.next().await.unwrap() {
                keys.push(pair.value.to_vec());
            }
            keys
        };
        assert!(!keys.is_empty(), "the seal key is stored");
        for key in keys {
            let mut hex = String::new();
            for byte in key {
                hex.push_str(&format!("{byte:02x}"));
            }
            assert!(!text.contains(&hex[..16]), "a key leaked into {text}");
        }
    })
    .unwrap();
}

#[test]
fn a_sealed_whole_read_over_the_cap_is_refused() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 1000).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;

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
fn a_sealed_value_with_its_key_deleted_is_an_error_naming_the_field() {
    workers::block_on(async {
        let (db, executor) = node(SDL, 0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        assert!(drop_keys(&db, b"k").await > 0);

        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;

        assert!(
            errors.iter().any(|e| e.contains("Recording.audio")),
            "{errors:?}"
        );
        assert!(data["Recording"][0]["audio"]["bytes"].is_null(), "{data}");
    })
    .unwrap()
}

#[test]
fn a_title_update_keeps_the_sealed_audio_readable() {
    workers::block_on(async {
        let (_, executor) = node(SDL, 0).await;
        let audio = bytes(LARGE);
        add(executor.as_ref(), "talk", &audio).await;
        let (_, errors) = run(
            executor.as_ref(),
            r#"mutation { update_Recording(filter: {title: {_eq: "talk"}}, input: {title: "talk 2"}) { _docID } }"#,
        )
        .await;
        assert!(errors.is_empty(), "{errors:?}");

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { audio { bytes(offset: 204790) } } }",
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
