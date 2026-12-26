//! A lens migration carries a Blob value unchanged (`defra.blob.read`).

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddDoc, ConfigureMigration, GetCollections, PatchCollection, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

use super::support::{add, recording};

/// Go's Blob is a hex string, so these shapes are Rust's alone.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

#[test]
#[mantra_macros::req_test("defra.blob.read")]
fn a_copied_blob_reads_back_with_the_same_identity() {
    TestCase {
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![
            add(recording(None)),
            GetCollections {
                common: Common {
                    capture: captures([("version0", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Recording".into(),
                doc_map: Some(json!({ "title": "talk", "audio": "aGVsbG8=" })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
                    [
                        { "op": "add", "path": "/Recording/Fields/-", "value":
                            { "Name": "track", "Kind": "Blob", "Typ": "lww",
                              "Pieces": { "Cutter": "fastcdc", "Version": 1,
                                          "MinKiB": 64, "AvgKiB": 128, "MaxKiB": 512 } } }
                    ]
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                common: Common {
                    capture: captures([("version1", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            ConfigureMigration {
                source_version_id: Text::reference("version0"),
                destination_version_id: Text::reference("version1"),
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "src": "audio", "dst": "track" }),
                        path: "bin/lenses/copy.wasm".into(),
                    }]),
                },
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    "query { Recording { audio { hash size bytes } track { hash size bytes } } }"
                        .into(),
                expected_data: json!({
                    "Recording": [{
                        "audio": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" },
                        "track": { "hash": HELLO, "size": 5, "bytes": "aGVsbG8=" }
                    }]
                }),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}
