use super::{around, capture_end, collection, doc_in, names, query};
use integration_test::test_case::TestCase;
use serde_json::json;

const STAMPS: [(&str, &str); 4] = [
    ("jan", "2026-01-05T18:05:40Z"),
    ("feb", "2026-02-10T09:00:00Z"),
    ("mar", "2026-03-15T12:30:00Z"),
    ("apr", "2026-04-20T08:15:00Z"),
];

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn a_filtered_out_boundary_keeps_its_recorded_key() {
    TestCase::from_actions(vec![
        collection(r#"type Tally { count: Int @crdt(type: "pcounter") @index }"#),
        doc_in("Tally", json!({"count": 0})),
        doc_in("Tally", json!({"count": 1})),
        doc_in("Tally", json!({"count": 2})),
        capture_end(
            query(
                "query { _cursor { Tally(first: 1, order: {count: ASC}, filter: {count: {_lt: 3}}) { count } _pageInfo { endCursor } } }",
                json!({"_cursor": {"Tally": [{"count": 0}], "_pageInfo": {"endCursor": {"$match": "nonemptyString"}}}}),
            ),
            "boundary",
        ),
        query(
            "mutation { update_Tally(filter: {count: {_eq: 0}}, input: {count: 3}) { count } }",
            json!({"update_Tally": [{"count": 3}]}),
        ).into(),
        query(
            around(
                "query { _cursor { Tally(first: 1, after: \"",
                "boundary",
                "\", order: {count: ASC}, filter: {count: {_lt: 3}}) { count } _pageInfo { hasNext } } }",
            ),
            json!({"_cursor": {"Tally": [{"count": 1}], "_pageInfo": {"hasNext": true}}}),
        ).into(),
    ]).execute();
}

// A is 22:30 UTC, before B as an instant but after B as text.
const OFFSET_STAMPS: [(&str, &str); 2] = [
    ("A", "2026-01-01T00:30:00+02:00"),
    ("B", "2025-12-31T23:00:00Z"),
];

fn pages_by_stamp(
    collection_name: &str,
    kind: &str,
    stamps: &[(&str, &str)],
    first: &[&str],
    second: &[&str],
) {
    let size = first.len();
    let mut actions = vec![collection(&format!(
        "type {collection_name} {{ name: String stamp: {kind} @index }}"
    ))];
    actions.extend(
        stamps
            .iter()
            .map(|(name, stamp)| doc_in(collection_name, json!({ "name": name, "stamp": stamp }))),
    );
    actions.extend([
        capture_end(
            query(
                format!("query {{ _cursor {{ {collection_name}(first: {size}, order: [{{stamp: ASC}}]) {{ name }} _pageInfo {{ endCursor hasNext }} }} }}"),
                json!({ "_cursor": {
                    collection_name: names(first),
                    "_pageInfo": { "endCursor": { "$match": "nonemptyString" }, "hasNext": true },
                } }),
            ),
            "boundary",
        ),
        query(
            around(
                &format!("query {{ _cursor {{ {collection_name}(first: {size}, after: \""),
                "boundary",
                "\", order: [{stamp: ASC}]) { name } _pageInfo { hasNext } } }",
            ),
            json!({ "_cursor": { collection_name: names(second), "_pageInfo": {"hasNext":false} } }),
        )
        .into(),
    ]);
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn a_date_like_string_pages_as_a_string() {
    pages_by_stamp("Event", "String", &STAMPS, &["jan", "feb"], &["mar", "apr"]);
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn a_datetime_pages_across_the_boundary() {
    pages_by_stamp(
        "Reading",
        "DateTime",
        &STAMPS,
        &["jan", "feb"],
        &["mar", "apr"],
    );
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn offset_text_resumes_in_lexical_order() {
    pages_by_stamp("Event", "String", &OFFSET_STAMPS, &["B"], &["A"]);
}

#[test]
#[mantra_macros::req_test("defra.cursor.seek")]
fn offset_datetimes_resume_in_instant_order() {
    pages_by_stamp("Reading", "DateTime", &OFFSET_STAMPS, &["A"], &["B"]);
}
