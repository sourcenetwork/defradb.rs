//! The `weak_create` of a collection section, and the create gate admitting
//! through it.

use integration_test::actions::{AddDoc, Request};
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::super::create_gate::common::{add_collection, add_policy, sdl, Action, LIBRARY};
use super::common::{grant, refused, CLIENTS};

/// The library with a contributor on authors, who may create books
/// tentatively.
fn library_with_contributors() -> String {
    LIBRARY
        .replace(
            "  - name: publish\n    expr: publisher\n",
            "  - name: publish\n    expr: publisher\n  - name: contribute\n    expr: contributor\n",
        )
        .replace(
            "  - name: publisher\n    types:\n    - actor\n",
            "  - name: publisher\n    types:\n    - actor\n  - name: contributor\n    types:\n    - actor\n",
        )
        .replace(
            "    create: author->publish\n",
            "    create: author->publish\n    weak_create: author->contribute\n",
        )
}

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn a_weak_create_of_the_shape_of_create_is_accepted() {
    run(vec![add_policy(&library_with_contributors(), "library")]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.weak_create")]
fn an_empty_open_or_subtracting_weak_create_is_refused() {
    let policy = library_with_contributors();
    let with = |weak: &str| policy.replace("weak_create: author->contribute", weak);
    run(vec![
        refused(
            &with(r#"weak_create: """#),
            "collection weak_create of resource 'book' must not be empty: omit it to have no tentative creates",
        ),
        refused(
            &with(r#"weak_create: "*""#),
            r#"collection weak_create of resource 'book' cannot be "*": omit create, or write "*" there, to let anyone create"#,
        ),
        refused(
            &with("weak_create: author->contribute - editor"),
            "collection weak_create of resource 'book' must be a union or intersection of relations and arrows: it uses difference",
        ),
    ]);
}

const BOUND: &str = r#"
    type Book @governed(root: "root-a") @policy(id: "{library}", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
    type Author @policy(id: "{library}", resource: "author") {
        name: String
    }
"#;

fn add_dune(seed: u64, expected_error: Option<&str>) -> Action {
    Request {
        request: sdl(
            r#"mutation { add_Book(input: {title: "Dune", author: "{mike}"}) { title } }"#,
            &["mike"],
        ),
        expected_data: if expected_error.is_none() {
            json!({ "add_Book": [{ "title": "Dune" }] })
        } else {
            serde_json::Value::Null
        },
        expected_error: expected_error.map(Into::into),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.weak_create")]
fn a_contributor_creates_through_weak_create() {
    run(vec![
        add_policy(&library_with_contributors(), "library"),
        add_collection(BOUND, &["library"], None),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Mike" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("mike", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        grant("Author", "mike", "contributor", 2),
        add_dune(3, Some("not authorized to create document ")),
        add_dune(2, None),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.owner_holds_all")]
fn the_owner_of_an_author_creates_a_book_through_it_without_a_grant() {
    run(vec![
        add_policy(LIBRARY, "library"),
        add_collection(BOUND, &["library"], None),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Mike" })),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("mike", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        add_dune(3, Some("not authorized to create document ")),
        add_dune(1, None),
    ]);
}
