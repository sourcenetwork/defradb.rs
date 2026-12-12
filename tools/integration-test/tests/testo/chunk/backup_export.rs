//! A block backup of a collection with a `@chunk` field holds its chunk
//! collection too (`defra.chunk.backup.export`).

use integration_test::actions::ExportBackup;
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{add_article, add_article_collection, body, read_chunks, CHUNKS};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

#[test]
#[mantra_macros::req_test("defra.chunk.backup.export")]
#[mantra_macros::req_test("defra.backup.car.export.collections")]
fn a_backup_of_an_article_brings_its_chunk_collection() {
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(vec![
            add_article_collection(),
            add_article(&body(5, "harbours"), "article"),
            read_chunks("source", 5, None),
            ExportBackup {
                collections: vec!["Article".into()],
                expected_data: json!({
                    "kind": "full",
                    "collections": ["Article"],
                    "holds": m::unordered(json!([
                        { "name": "Article", "documents": 1 },
                        { "name": CHUNKS, "documents": 5 },
                    ])),
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
