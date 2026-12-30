use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, DeleteCollection, DeleteDoc, GetCollections,
    PatchCollection, Request, Truncate,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

fn users() -> Actions {
    AddCollection {
        sdl: "type Users { name: String }".into(),
        ..Default::default()
    }
    .into()
}

fn add_user(name: &str) -> Actions {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({"name": name})),
        common: Common {
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn expect_no_users() -> Actions {
    Request {
        request: "query { Users(showDeleted: true) { name } }".into(),
        expected_data: json!({"Users": []}),
        ..Default::default()
    }
    .into()
}

fn refused(name: &str) -> Actions {
    let reason = "cannot delete a collection that has documents, \
                  first delete the documents and then delete the version";
    DeleteCollection {
        names: vec![name.into()],
        common: Common {
            envelope: true,
            ..Default::default()
        },
        // Rust prefixes the refusal with `invalid patch:`, while Go appends the
        // collection's name and version; both carry the same reason.
        expected_data: json!({
            "result": null,
            "error": m::substring(reason)
        }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents", "go.collection.delete.recreate")]
fn live_and_soft_deleted_rows_block_deletion() {
    TestCase::from_actions(vec![
        users(),
        add_user("Alice"),
        refused("Users"),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({"Users": [{"name": "Alice"}]}),
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "Users".into(),
            doc_id: Text::reference("Alice"),
            ..Default::default()
        }
        .into(),
        refused("Users"),
        Truncate {
            collection: "Users".into(),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["Users".into()],
            active_only: true,
            ..Default::default()
        }
        .into(),
        users(),
        expect_no_users(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents", "go.collection.delete.recreate")]
fn truncating_live_rows_allows_deletion_and_recreation() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(vec![
            users(),
            add_user("Alice"),
            add_user("Bob"),
            refused("Users"),
            Request {
                request: "query { Users(order: {name: ASC}) { _docID name } }".into(),
                expected_data: json!({"Users": [
                    {"_docID": m::r("Alice"), "name": "Alice"},
                    {"_docID": m::r("Bob"), "name": "Bob"}
                ]}),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "Users".into(),
                ..Default::default()
            }
            .into(),
            expect_no_users(),
            DeleteCollection {
                names: vec!["Users".into()],
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                expected_data: json!({"collections": []}),
                ..Default::default()
            }
            .into(),
            users(),
            expect_no_users(),
            add_user("Carol"),
            Request {
                request: "query { Users { _docID name } }".into(),
                expected_data: json!({"Users": [{"_docID": m::r("Carol"), "name": "Carol"}]}),
                ..Default::default()
            }
            .into(),
        ])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.with_documents")]
fn materialized_rows_block_deletion() {
    TestCase::from_actions(vec![
        users(),
        add_user("Alice"),
        AddView {
            query: "Users { name }".into(),
            sdl: "type Names @materialized(if: true) { name: String }".into(),
            ..Default::default()
        }
        .into(),
        refused("Names"),
        Request {
            request: "query { Names { name } }".into(),
            expected_data: json!({"Names": [{"name": "Alice"}]}),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.delete.recreate")]
fn recreating_a_patched_collection_starts_fresh() {
    TestCase::from_actions(vec![
        users(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":11}}]"#.into(),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["Users".into()],
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Users { age: Int }".into(),
            ..Default::default()
        }
        .into(),
        GetCollections {
            get_inactive: Some(true),
            expected_data: json!({"collections": [m::object(json!({"Name": "Users", "IsActive": true}))]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_error: Some(r#"Cannot query field "name" on type "Users"."#.into()),
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
