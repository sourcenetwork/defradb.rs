//! A Blob filter compares `{hash, size}`, never bytes as text
//! (`defra.blob.filter.eq`, `.in`, `.like`, `.order`).

use integration_test::actions::{Actions, AddDoc, Request};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

use super::support::{add, recording};

/// The BLAKE3 CIDv1 of the five bytes `hello`.
const HELLO: &str = "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4";

/// The BLAKE3 CIDv1 of the ten bytes `0123456789`, which no document holds.
const TEN: &str = "bafkr4ictwy5g7sdalugazzkzgf5aaf35okw3etlgsi26jsiu6rb2ray4ue";

/// Three documents: `a` holding `hello`, `b` holding `world`, and `c` holding
/// no value.
fn three_documents() -> Vec<Actions> {
    vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "a", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "b", "audio": "d29ybGQ=" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "c", "audio": null })),
            ..Default::default()
        }
        .into(),
    ]
}

/// A query of `Recording` asking only for `title`, so the filter is shown to
/// match documents without the Blob field being selected.
fn asking(filter: &str, expected: serde_json::Value) -> Request {
    Request {
        request: format!(
            "query {{ Recording(filter: {filter}, order: {{title: ASC}}) {{ title }} }}"
        )
        .into(),
        expected_data: json!({ "Recording": expected }),
        common: Common {
            compare: Some(true),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.eq")]
fn eq_matches_only_the_document_holding_that_identity() {
    let mut actions = three_documents();
    actions.push(
        asking(
            &format!("{{audio: {{_eq: {{hash: \"{HELLO}\", size: 5}}}}}}"),
            json!([{ "title": "a" }]),
        )
        .into(),
    );
    // The same hash at another size is another value, so it matches nothing.
    actions.push(
        asking(
            &format!("{{audio: {{_eq: {{hash: \"{HELLO}\", size: 6}}}}}}"),
            json!([]),
        )
        .into(),
    );
    // `_neq` returns the document holding another value and the one holding
    // none.
    actions.push(
        asking(
            &format!("{{audio: {{_neq: {{hash: \"{HELLO}\", size: 5}}}}}}"),
            json!([{ "title": "b" }, { "title": "c" }]),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.in")]
fn in_lists_the_identities_and_nin_the_rest() {
    let mut actions = three_documents();
    actions.push(
        asking(
            &format!(
                "{{audio: {{_in: [{{hash: \"{HELLO}\", size: 5}}, {{hash: \"{TEN}\", size: 10}}]}}}}"
            ),
            json!([{ "title": "a" }]),
        )
        .into(),
    );
    // A listed size that does not match the hash it is listed with matches no
    // value, and neither does a hash no document holds.
    actions.push(
        asking(
            &format!(
                "{{audio: {{_in: [{{hash: \"{HELLO}\", size: 10}}, {{hash: \"{TEN}\", size: 10}}]}}}}"
            ),
            json!([]),
        )
        .into(),
    );
    actions.push(
        asking(
            &format!("{{audio: {{_nin: [{{hash: \"{HELLO}\", size: 5}}]}}}}"),
            json!([{ "title": "b" }, { "title": "c" }]),
        )
        .into(),
    );
    TestCase::from_actions(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.like")]
fn like_and_ilike_on_a_blob_field_are_refused() {
    for operator in ["_like", "_ilike", "_nlike", "_nilike"] {
        let mut actions = three_documents();
        actions.push(
            Request {
                request: format!(
                    "query {{ Recording(filter: {{audio: {{{operator}: \"%FF99%\"}}}}) {{ title }} }}"
                )
                .into(),
                expected_error: Some(format!(
                    "{operator} is not supported on a Blob field. Field: Recording.audio"
                )),
                ..Default::default()
            }
            .into(),
        );
        TestCase::from_actions(actions).execute();
    }
}

#[test]
#[mantra_macros::req_test("defra.blob.filter.order")]
fn ordering_by_a_blob_field_is_refused_and_a_scalar_orders_as_usual() {
    TestCase::from_actions(vec![
        add(recording(None)),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "b", "audio": "aGVsbG8=" })),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Recording".into(),
            doc_map: Some(json!({ "title": "a", "audio": "d29ybGQ=" })),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording(order: {audio: ASC}) { title } }".into(),
            expected_error: Some(
                "ordering is not supported on a Blob field. Field: Recording.audio".into(),
            ),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Recording(order: {audio: DESC}) { title } }".into(),
            expected_error: Some(
                "ordering is not supported on a Blob field. Field: Recording.audio".into(),
            ),
            ..Default::default()
        }
        .into(),
        // The same query ordered by a scalar field is served.
        Request {
            request: "query { Recording(order: {title: ASC}) { title } }".into(),
            expected_data: json!({ "Recording": [{ "title": "a" }, { "title": "b" }] }),
            common: Common {
                compare: Some(true),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ])
    .execute();
}
