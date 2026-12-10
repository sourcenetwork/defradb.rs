//! A chunk its own app read check refuses never scores its article
//! (`defra.chunk.rank.own_app`).

use integration_test::actions::{AddCollection, AddDoc, NewNode, Request};
use integration_test::m;
use serde_json::json;

use super::embed_support::{embedded_schema, model_embedded, vectors_written};
use super::rank_support::{body_about, ranked, score};
use super::support::{on, without_default_node, CHUNKS};

const OPEN: &str = "open";
const REFUSED: &str = "refused";

#[test]
#[mantra_macros::req_test("defra.chunk.rank.own_app")]
fn a_chunk_its_own_app_check_refuses_never_scores_its_article() {
    let mut actions = vec![model_embedded(&[])];
    for (name, refuse_reads) in [(OPEN, None), (REFUSED, Some(CHUNKS.to_owned()))] {
        actions.push(
            NewNode {
                refuse_reads,
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddCollection {
                sdl: embedded_schema(None),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({ "title": "rivers", "body": body_about(&["rivers"]) })),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
        );
        actions.push(vectors_written(Some(name)));
    }

    let mut open = ranked(
        ", limit: 1",
        json!([{ "title": "rivers", "sim": score([1.0, 0.0, 0.0]) }]),
    );
    open.common = on(Some(OPEN));
    let mut refused = ranked(", limit: 1", json!([{ "title": "rivers", "sim": null }]));
    refused.common = on(Some(REFUSED));
    refused.expected_extensions = json!(m::object(json!({
        "warnings": [m::object(json!({
            "code": "VECTOR_INDEX_UNUSED",
            "detail": { "field": "body_v", "reason": "filter" },
            "message": m::nonempty_string(),
        }))],
    })));
    actions.extend([
        open.into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            expected_data: json!({ CHUNKS: [] }),
            common: on(Some(REFUSED)),
            ..Default::default()
        }
        .into(),
        refused.into(),
    ]);
    without_default_node(actions).execute();
}
