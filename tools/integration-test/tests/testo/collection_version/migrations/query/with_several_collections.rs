use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{AddCollection, AddDoc, PatchCollection, Request};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.collection_version.patch.migration_every_collection")]
fn a_patch_lens_migrates_every_collection_it_versions() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Book {
                        title: String
                        rank: Int
                    }
                    type Author {
                        name: String
                        rank: Int
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": "Dune", "rank": 20 })),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Herbert", "rank": 10 })),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[
                    { "op": "add", "path": "/Book/Fields/-", "value": {"Name": "pages", "Kind": "Int"} },
                    { "op": "add", "path": "/Author/Fields/-", "value": {"Name": "born", "Kind": "Int"} }
                ]"#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({ "field": "rank", "value": 5 }),
                        path: "bin/lenses/increment.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"query {
                    Book { title rank pages }
                    Author { name rank born }
                }"#
                .into(),
                expected_data: json!({
                    "Book": [{ "title": "Dune", "rank": 25, "pages": null }],
                    "Author": [{ "name": "Herbert", "rank": 15, "born": null }],
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute()
}
