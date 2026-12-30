//! Compare complete commit rows, not just the heights of valid CIDs.
use integration_test::actions::{AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};

fn commits(args: &str, rows: Value, names: &[&str]) -> Request {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("doc"),
            Text::from(format!(r#""{args}) {{ cid height }} }}"#)),
        ]),
        expected_data: json!({"_commits":rows}),
        common: Common {
            capture: names
                .iter()
                .enumerate()
                .map(|(i, name)| ((*name).to_owned(), format!("/data/_commits/{i}")))
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn ascending() -> Value {
    m::all(json!([
        m::unordered(json!([
            m::r("h0"),
            m::r("h1"),
            m::r("h2"),
            m::r("h3"),
            m::r("h4")
        ])),
        m::sorted_strings("cid")
    ]))
}

fn descending() -> Value {
    json!([m::r("e"), m::r("d"), m::r("c"), m::r("b"), m::r("a")])
}

#[test]
#[mantra_macros::req_test("go.query.commits.order")]
fn cid_order_compares_complete_rows_even_at_the_same_height() {
    let history = [1, 1, 1, 2, 2]
        .map(|height| json!({"height":height,"cid":m::all(json!([m::cid(),m::unique("commit")]))}));
    TestCase {
        id: integration_test::scenario_id!(),

        actions: vec![
            AddCollection {
                sdl: "type Users { name: String age: Int verified: Boolean }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "John", "age": 21})),
                common: Common {
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({"age": 22}),
                expected_data: json!({}),
                ..Default::default()
            }
            .into(),
            // Capture the membership independently. All five IDs must be distinct.
            commits(
                "",
                m::unordered(json!(history)),
                &["h0", "h1", "h2", "h3", "h4"],
            )
            .into(),
            // Two height-1 CIDs here begin with bafyreia4 and bafyreiah. Decoding
            // their blocks' identifiers would reverse this pair.
            commits(
                ", order: {cid: ASC}",
                ascending(),
                &["a", "b", "c", "d", "e"],
            )
            .into(),
            commits(", order: {cid: DESC}", descending(), &[]).into(),
            commits(
                ", order: {cid: ASC}, offset: 1, limit: 2",
                json!([m::r("b"), m::r("c")]),
                &[],
            )
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
