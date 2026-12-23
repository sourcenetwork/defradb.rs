use integration_test::actions::{AddCollection, AddView, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

const CLIENTS: &[ClientType] = &[
    ClientType::InProcess,
    ClientType::RustHttp,
    ClientType::GoHttp,
    ClientType::Cli,
];

fn refusal(request: &str, operation_name: Option<&str>, root: &str) -> Request {
    Request {
        request: request.into(),
        operation_name: operation_name.map(str::to_owned),
        expected_error: Some(format!(
            "Cannot query field \"{root}\" on type \"Subscription\"."
        )),
        ..Default::default()
    }
}

fn refused_all(id: &'static str, cases: &[(&str, &str)]) -> TestCase {
    let mut actions = vec![AddCollection {
        sdl: "type Doc { label: String } type Other { label: String }".into(),
        ..Default::default()
    }
    .into()];
    actions.extend(
        cases
            .iter()
            .map(|(request, root)| refusal(request, None, root).into()),
    );
    TestCase {
        id,
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
}

fn refused_without_sse(id: &'static str, request: &str, root: &str) -> TestCase {
    refused_all(id, &[(request, root)])
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn aggregate_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "subscription { COUNT(Doc: {}) }",
        "COUNT",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn cursor_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "subscription { _cursor { Doc(order: {label: ASC}) { label } } }",
        "_cursor",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn document_updates_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        r#"subscription { _documentUpdates(collection: "Doc") { head } }"#,
        "_documentUpdates",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn join_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "subscription { _join { label } }",
        "_join",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn similarity_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "subscription { SIMILARITY { label } }",
        "SIMILARITY",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn encrypted_subscription_is_refused_without_sse() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "subscription { encrypted_Doc { docIDs } }",
        "encrypted_Doc",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn an_unsupported_field_among_several_roots_is_refused_without_sse() {
    refused_all(
        integration_test::scenario_id!(),
        &[
            ("subscription { _join { label } Other { label } }", "_join"),
            (
                "subscription { Other { label } SIMILARITY { label } }",
                "SIMILARITY",
            ),
            ("subscription { COUNT(Doc: {}) Other { label } }", "COUNT"),
            (
                "subscription { ...F ...F } fragment F on Subscription { _join { label } }",
                "_join",
            ),
        ],
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn an_unsupported_root_is_refused_before_the_operation_is_selected() {
    refused_without_sse(
        integration_test::scenario_id!(),
        "query Read { Doc { label } } subscription Watch { COUNT(Doc: {}) }",
        "COUNT",
    )
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn every_subscription_of_a_document_is_refused_before_one_is_selected() {
    let mut test = refused_all(integration_test::scenario_id!(), &[]);
    for (query, operation_name) in [
        (
            "subscription Watch { Doc { label } } subscription Bad { COUNT(Doc: {}) }",
            Some("Watch"),
        ),
        (
            "query Health { __typename } subscription Watch { COUNT(Doc: {}) }",
            Some("Watch"),
        ),
    ] {
        test.actions
            .push(refusal(query, operation_name, "COUNT").into());
    }
    test.execute();
}

#[test]
#[mantra_macros::req_test("defra.events.subscription.roots")]
fn an_embedded_only_view_interface_is_no_subscription_root() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Author { name: String books: [Book] } type Book { name: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Author { name books { name } }".into(),
                sdl: "type AuthorView @materialized(if: false) { name: String books: [BookView] } interface BookView { name: String }"
                    .into(),
                ..Default::default()
            }
            .into(),
            refusal("subscription { BookView { name } }", None, "BookView").into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
