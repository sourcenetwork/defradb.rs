use integration_test::actions::{Actions, AddCollection, DeleteCollection, GetCollections};
use integration_test::scenario::{captures, Common};
use integration_test::{m, test_case::TestCase, ClientType};
use serde_json::json;

fn setup() -> Vec<Actions> {
    let mut actions = vec![AddCollection {
        sdl: "type Users { name: String } type Books { title: String }".into(),
        ..Default::default()
    }
    .into()];
    for name in ["Users", "Books"] {
        actions.push(
            GetCollections {
                collection_name: Some(name.into()),
                common: Common {
                    capture: captures([(name, "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

fn delete(names: &[&str], error: Option<&str>) -> Actions {
    DeleteCollection {
        names: names.iter().copied().map(String::from).collect(),
        expected_error: error.map(String::from),
        ..Default::default()
    }
    .into()
}

fn unchanged(name: &str) -> Actions {
    GetCollections {
        collection_name: Some(name.into()),
        expected_data: json!({
            "collections": [m::object(json!({"Name": name, "VersionID": m::r(name)}))]
        }),
        ..Default::default()
    }
    .into()
}

fn gone() -> Actions {
    GetCollections {
        get_inactive: Some(true),
        expected_data: json!({"collections":[]}),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.collection.delete.csv")]
fn an_empty_member_refuses_the_whole_batch() {
    let mut actions = setup();
    for batch in [&["", "Users"][..], &["Users", ""], &["Users", "", "Books"]] {
        actions.push(delete(batch, Some("collection name can't be empty")));
        actions.extend([unchanged("Users"), unchanged("Books")]);
    }
    actions.extend([delete(&["Users", "Books"], None), gone()]);
    TestCase {
        id: integration_test::scenario_id!(),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection.delete.csv")]
fn http_keeps_spaces_in_collection_names() {
    let mut actions = setup();
    actions.extend([
        delete(&[" Books"], Some("not found")),
        unchanged("Users"),
        unchanged("Books"),
        delete(&["Users", " Books"], Some("not found")),
        unchanged("Users"),
        unchanged("Books"),
        delete(&["Users", "Users"], None),
        unchanged("Books"),
        delete(&["Books"], None),
        gone(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::GoHttp]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection.delete.csv")]
fn the_cli_trims_without_dropping_members() {
    let mut actions = setup();
    actions.extend([
        delete(
            &["Users", "  ", "Books"],
            Some("collection name can't be empty"),
        ),
        unchanged("Users"),
        unchanged("Books"),
        delete(&[" Users", " Books "], None),
        gone(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}
