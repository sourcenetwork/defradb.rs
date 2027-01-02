use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, ConnectPeers, GetCollections, LensFile, NewNode, Request,
    SetActiveCollectionVersion, SyncCollectionVersions,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.net.sync.function_is_kept")]
fn a_missing_lens_does_not_hold_back_another_version() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("unavailable.wasm");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            NewNode {
                network: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            NewNode {
                network: true,
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(super::projection::input_length_module()),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![LensModule {
                        path: format!("file://{}", path.display()),
                        arguments: json!({}),
                    }]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Broken { name: String flag: String @function(transform: \""),
                    Text::reference("lens"),
                    Text::from("\") }"),
                ]),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Broken".into()),
                filtered: true,
                common: Common {
                    capture: captures([("broken", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Good { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Good".into()),
                filtered: true,
                common: Common {
                    capture: captures([("good", "/collections/0/VersionID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(b"unavailable".to_vec()),
                legacy_lens: Some(Text::reference("lens")),
                remove_root: true,
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            SyncCollectionVersions {
                version_ids: vec![Text::reference("broken"), Text::reference("good")],
                expected_error: Some("block".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Broken".into()),
                get_inactive: Some(true),
                expected_data: json!({"collections": []}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: Text::reference("good"),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Good".into(),
                doc_map: Some(json!({"name":"Ada"})),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Good { name } }".into(),
                expected_data: json!({"Good":[{"name":"Ada"}]}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
