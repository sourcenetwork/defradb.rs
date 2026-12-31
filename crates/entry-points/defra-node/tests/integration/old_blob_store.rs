//! A store main wrote when a Blob was text: its values read as bytes, and its indexes
//! find them by hash and size.

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use defra_node::{Node, NodeBuilder};
use serde_json::{json, Value};

fn materialize(directory: &Path) -> PathBuf {
    let encoded: String = include_str!("../fixtures/main_blobs.regolith.tar.zst.b64")
        .split_whitespace()
        .collect();
    let compressed = BASE64_STANDARD.decode(encoded).expect("decode the store");
    let archive = zstd::stream::decode_all(compressed.as_slice()).expect("decompress the store");
    let path = directory.join("main_blobs");
    fs::create_dir(&path).expect("create the store directory");
    tar::Archive::new(archive.as_slice())
        .unpack(&path)
        .expect("unpack the store");
    path
}

async fn answer(node: &Node, request: &str) -> Value {
    let response = node.execute(request).await;
    assert!(
        response.errors.is_empty(),
        "{request}: {:?}",
        response.errors
    );
    response.data.expect("an answer")
}

async fn titles_holding(node: &Node, audio: &Value) -> Value {
    let filter = format!("{{hash: {}, size: {}}}", audio["hash"], audio["size"]);
    let request =
        format!("query {{ Recording(filter: {{audio: {{_eq: {filter}}}}}) {{ title }} }}");
    let explained = answer(
        node,
        &format!("query @explain(type: execute) {}", &request[6..]),
    )
    .await;
    assert!(
        explained.to_string().contains("\"indexFetches\":1"),
        "{explained}"
    );
    answer(node, &request).await["Recording"].take()
}

#[test]
#[mantra_macros::req_test("defra.blob.old_text")]
fn blobs_main_stored_as_text_read_as_their_bytes() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = materialize(directory.path());
        let node = NodeBuilder::default()
            .data_path(&path)
            .build()
            .await
            .unwrap();

        let read = answer(
            &node,
            "query { Recording(order: {title: ASC}) {
                title audio { size bytes } cover { size bytes }
            } }",
        )
        .await;
        assert_eq!(
            read,
            json!({ "Recording": [
                {
                    "title": "hello",
                    "audio": { "size": 5, "bytes": "SGVsbG8=" },
                    "cover": { "size": 2, "bytes": "AP8=" },
                },
                { "title": "none", "audio": null, "cover": null },
                {
                    "title": "not hex",
                    "audio": { "size": 8, "bytes": "bm90IGhleCE=" },
                    "cover": null,
                },
                {
                    "title": "world",
                    "audio": { "size": 5, "bytes": "d29ybGQ=" },
                    "cover": { "size": 2, "bytes": "AQI=" },
                },
            ]})
        );

        // Another field changes without the Blob being written again.
        let updated = answer(
            &node,
            r#"mutation { update_Recording(
                filter: {title: {_eq: "hello"}}, input: {title: "greeting"}
            ) { title audio { bytes } } }"#,
        )
        .await;
        assert_eq!(
            updated["update_Recording"],
            json!([{ "title": "greeting", "audio": { "bytes": "SGVsbG8=" } }])
        );
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.old_text")]
fn an_index_main_built_on_a_blob_finds_it_by_hash_and_size() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = materialize(directory.path());
        // The second open finds the indexes already rebuilt.
        for _ in 0..2 {
            let node = NodeBuilder::default()
                .data_path(&path)
                .build()
                .await
                .unwrap();
            let read = answer(
                &node,
                "query { Recording(order: {title: ASC}) { title audio { hash size } } }",
            )
            .await;
            for row in read["Recording"].as_array().unwrap() {
                if !row["audio"].is_null() {
                    let found = titles_holding(&node, &row["audio"]).await;
                    assert_eq!(found, json!([{ "title": row["title"] }]));
                }
            }

            let refused = node
                .execute(r#"mutation { add_Clip(input: {name: "copy", data: "aGk="}) { name } }"#)
                .await;
            assert!(
                format!("{:?}", refused.errors).contains("violates unique index"),
                "{:?}",
                refused.errors
            );
            node.shutdown().await.unwrap();
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.view")]
fn a_view_main_stored_over_a_blob_answers_its_members() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let path = materialize(directory.path());
        let node = NodeBuilder::default()
            .data_path(&path)
            .build()
            .await
            .unwrap();

        // First the rows main kept, then rows this version wrote.
        for _ in 0..2 {
            for view in ["LiveRecording", "KeptRecording"] {
                let read = answer(
                    &node,
                    &format!(
                        "query {{ {view} {{ title audio {{ size bytes }} }} }}"
                    ),
                )
                .await;
                assert_eq!(
                    read[view],
                    json!([
                        { "title": "hello", "audio": { "size": 5, "bytes": "SGVsbG8=" } },
                        { "title": "world", "audio": { "size": 5, "bytes": "d29ybGQ=" } },
                        { "title": "not hex", "audio": { "size": 8, "bytes": "bm90IGhleCE=" } },
                        { "title": "none", "audio": null },
                    ]),
                    "{view}"
                );

                let source = answer(
                    &node,
                    r#"query { Recording(filter: {title: {_eq: "hello"}}) { audio { hash size } } }"#,
                )
                .await;
                let audio = &source["Recording"][0]["audio"];
                let found = answer(
                    &node,
                    &format!(
                        "query {{ {view}(filter: {{audio: {{_eq: {{hash: {}, size: {}}}}}}}) {{ title }} }}",
                        audio["hash"], audio["size"]
                    ),
                )
                .await;
                assert_eq!(found[view], json!([{ "title": "hello" }]), "{view}");
            }

            for view in ["LiveShelf", "KeptShelf"] {
                let read = answer(
                    &node,
                    &format!("query {{ {view} {{ name tomes {{ title cover {{ size bytes }} }} }} }}"),
                )
                .await;
                let cover = json!({ "size": 4, "bytes": "b2Rlcw==" });
                assert_eq!(
                    read[view],
                    json!([{ "name": "poems", "tomes": [{ "title": "odes", "cover": cover }] }]),
                    "{view}"
                );
            }
            for view in ["LivePerson", "KeptPerson"] {
                let read = answer(
                    &node,
                    &format!("query {{ {view} {{ name boss {{ name photo {{ size bytes }} }} }} }}"),
                )
                .await;
                let photo = json!({ "size": 3, "bytes": "YW5u" });
                assert_eq!(
                    read[view],
                    json!([
                        { "name": "ann", "boss": null },
                        { "name": "bob", "boss": { "name": "ann", "photo": photo } },
                    ]),
                    "{view}"
                );
            }
            for view in ["LiveGroup", "KeptGroup"] {
                let read = answer(
                    &node,
                    &format!("query {{ {view} {{ title recs {{ audio {{ size bytes }} }} }} }}"),
                )
                .await;
                assert_eq!(
                    read[view],
                    json!([
                        { "title": "hello", "recs": [{ "audio": { "size": 5, "bytes": "SGVsbG8=" } }] },
                        { "title": "world", "recs": [{ "audio": { "size": 5, "bytes": "d29ybGQ=" } }] },
                        { "title": "not hex", "recs": [{ "audio": { "size": 8, "bytes": "bm90IGhleCE=" } }] },
                        { "title": "none", "recs": [{ "audio": null }] },
                    ]),
                    "{view}"
                );
            }
            node.refresh_views(db::CollectionSelector::all())
                .await
                .unwrap();
        }
        node.shutdown().await.unwrap();
    })
    .unwrap()
}
