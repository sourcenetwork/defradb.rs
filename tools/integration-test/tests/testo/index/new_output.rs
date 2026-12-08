//! `client index new` prints the public JSON shape shared with Go's CLI.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, NewIndex};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_prints_the_public_json_shape() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Book { title: String }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "title".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                expected_data: json!({
                    "name": "Book_title_ASC",
                    "collection": "Book",
                    "fields": [{
                        "name": "title",
                        "direction": "ASC",
                    }],
                    "unique": false,
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
