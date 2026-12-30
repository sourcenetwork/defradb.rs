use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

fn user(id: &str, name: &str, age: i32) -> AddDoc {
    AddDoc {
        collection: "Users".into(),
        doc_map: Some(json!({ "Name": name, "Age": age })),
        common: Common {
            capture: captures([(id, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn quoted_id(id: &str) -> Text {
    Text::concat([Text::from("\""), Text::reference(id), Text::from("\"")])
}

fn id_list(ids: impl IntoIterator<Item = Text>) -> Text {
    let mut parts = vec![Text::from("[")];
    for (index, id) in ids.into_iter().enumerate() {
        if index != 0 {
            parts.push(Text::from(", "));
        }
        parts.push(id);
    }
    parts.push(Text::from("]"));
    Text::concat(parts)
}

fn doc_id(operator: &str, operand: Text) -> Text {
    Text::concat([
        Text::from("{_docID: {"),
        Text::from(operator),
        Text::from(": "),
        operand,
        Text::from("}}"),
    ])
}

fn not(filter: Text) -> Text {
    Text::concat([Text::from("{_not: "), filter, Text::from("}")])
}

fn filtered(filter: Text, users: Value) -> Request {
    Request {
        request: Text::concat([
            Text::from("query { Users(filter: "),
            filter,
            Text::from(") { _docID Name } }"),
        ]),
        expected_data: json!({ "Users": users }),
        common: Common {
            unordered_documents: vec!["/data/Users".into()],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.query.simple.doc-id.filter")]
fn negated_filters_return_the_complement() {
    complements(integration_test::scenario_id!(), None).execute();
}

#[test]
#[mantra_macros::req_test("go.query.simple.doc-id.filter")]
fn negated_filters_return_the_complement_volcano() {
    let mut case = complements(integration_test::scenario_id!(), Some(false));
    case.client_types = Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]);
    case.execute();
}

fn complements(id: &'static str, compiled_queries: Option<bool>) -> TestCase {
    let john = json!({ "_docID": m::r("doc0"), "Name": "John" });
    let bob = json!({ "_docID": m::r("doc1"), "Name": "Bob" });
    let alice = json!({ "_docID": m::r("doc2"), "Name": "Alice" });
    let everyone = || json!([john, bob, alice]);
    let selected = || id_list(["doc0", "doc2"].map(quoted_id));
    let unknown = || Text::from(r#""bae-52b9170d-b77a-5887-b877-cbdbb99b009a""#);
    let mixed = || id_list([quoted_id("doc0"), unknown()]);
    let all = id_list(["doc0", "doc1", "doc2"].map(quoted_id));

    let configured_node = compiled_queries.map(|enabled| {
        NewNode {
            compiled_queries: Some(enabled),
            ..Default::default()
        }
        .into()
    });
    let actions = configured_node
        .into_iter()
        .chain([
            AddCollection {
                sdl: "type Users { Name: String Age: Int }".into(),
                ..Default::default()
            }
            .into(),
            user("doc0", "John", 21).into(),
            user("doc1", "Bob", 32).into(),
            user("doc2", "Alice", 40).into(),
            filtered(doc_id("_neq", quoted_id("doc0")), json!([bob, alice])).into(),
            filtered(doc_id("_in", selected()), json!([john, alice])).into(),
            filtered(doc_id("_nin", selected()), json!([bob])).into(),
            filtered(doc_id("_nin", id_list([])), everyone()).into(),
            filtered(doc_id("_nin", all), json!([])).into(),
            filtered(doc_id("_neq", unknown()), everyone()).into(),
            filtered(doc_id("_nin", id_list([unknown()])), everyone()).into(),
            filtered(doc_id("_nin", mixed()), json!([bob, alice])).into(),
            filtered(not(doc_id("_eq", quoted_id("doc0"))), json!([bob, alice])).into(),
            filtered(not(doc_id("_in", selected())), json!([bob])).into(),
            filtered(not(doc_id("_eq", unknown())), everyone()).into(),
            filtered(not(doc_id("_in", mixed())), json!([bob, alice])).into(),
        ])
        .collect();

    TestCase {
        id,
        actions,
        ..Default::default()
    }
}
