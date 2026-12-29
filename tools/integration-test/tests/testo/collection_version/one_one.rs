//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::AddCollection;
use integration_test::test_case::TestCase;

#[test]
fn one_to_one_doc_relation_field_errors() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddCollection {
            sdl: r#"
                    type Doc {
                        author: Author
                    }

                    type Author {
                        doc: Doc @primary
                    }
                "#
            .into(),
            // The `Author.doc` field results in a virtual id field named `_docID` being auto-added
            // this then clashes with the std `_docID` field (the literal document id field).
            expected_error: Some("duplicate field. Name: _docID".to_string()),
            ..Default::default()
        }
        .into()],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.relation_primary")]
fn each_relation_needs_its_own_primary() {
    let duplicate = "relation can only have a single field set as primary";
    for (sdl, error) in [
        (
            r#"type A { x: B @relation(name: "x") @primary y: B @relation(name: "y") }
               type B { x: A @relation(name: "x") y: A @relation(name: "y") }"#,
            "relation missing field. Object: A, RelationName: y",
        ),
        (
            r#"type B { y: A @relation(name: "y") x: A @relation(name: "x") }
               type A { y: B @relation(name: "y") x: B @relation(name: "x") @primary }"#,
            "relation missing field. Object: B, RelationName: y",
        ),
        (
            r#"type A { x: B @relation(name: "x") @primary y: B @relation(name: "y") @primary }
               type B { x: A @relation(name: "x") y: A @relation(name: "y") @primary }"#,
            duplicate,
        ),
    ] {
        TestCase::from_actions(vec![AddCollection {
            sdl: sdl.into(),
            expected_error: Some(error.into()),
            ..Default::default()
        }
        .into()])
        .execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.relation_primary")]
fn two_relations_can_choose_opposite_primaries() {
    TestCase::from_actions(vec![AddCollection {
        sdl: r#"type A { x: B @relation(name: "x") @primary y: B @relation(name: "y") }
                type B { x: A @relation(name: "x") y: A @relation(name: "y") @primary }"#
            .into(),
        ..Default::default()
    }
    .into()])
    .execute();
}
