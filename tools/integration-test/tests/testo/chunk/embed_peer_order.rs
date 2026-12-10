//! A peer takes the vector of a chunk it has live, and one that reaches it
//! after the chunk's delete does not bring the chunk back
//! (`defra.chunk.embed.deferred.peer_order`).

use integration_test::actions::{Actions, AddCollection, NewNode, Request, WaitForPeersEvents};
use integration_test::scenario::{captures, Text};
use serde_json::json;

use super::embed_support::{
    chunks_have_no_vectors, chunks_have_vectors, chunks_of, embedded_schema, model_embedded,
    model_holds, paragraph, vectors_written,
};
use super::replicate_concurrent::{connect, sync};
use super::replicate_encrypted::disconnect;
use super::support::{
    add_article_on, body, eventually, on, update_article_on, without_default_node, CHUNKS,
};

fn two_nodes() -> Vec<Actions> {
    let mut actions = Vec::new();
    for node in ["db0", "db1"] {
        actions.extend([
            NewNode {
                network: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: embedded_schema(None),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions
}

/// Names the chunk on `db0` whose text starts with `start` after `name`.
fn read_chunk(start: &str, name: &str) -> Actions {
    let mut common = on(Some("db0"));
    common.capture = captures([(name, format!("/data/{CHUNKS}/0/_docID").as_str())]);
    Request {
        request: format!(
            r#"query {{ {CHUNKS}(filter: {{text: {{_like: "{start}%"}}}}) {{ _docID }} }}"#
        )
        .into(),
        common,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_order")]
fn a_late_vector_reaches_a_live_chunk_and_brings_no_deleted_one_back() {
    let before = [chunks_of(2, "music"), chunks_of(1, "rivers")].concat();
    let after = [chunks_of(1, "music"), chunks_of(1, "rivers")].concat();
    let mut actions = vec![model_embedded(&[]), model_holds(true)];
    actions.extend(two_nodes());
    actions.extend([
        add_article_on(&body(2, "music"), "edited", Some("db0")),
        add_article_on(&body(1, "rivers"), "kept", Some("db0")),
        read_chunk("Paragraph 1 is about music", "deleted_chunk"),
        read_chunk("Paragraph 0 is about rivers", "live_chunk"),
        connect(),
        sync(
            "Article",
            vec![Text::reference("edited"), Text::reference("kept")],
            "db1",
        ),
        eventually(chunks_have_no_vectors(&before, Some("db1"))),
        disconnect(),
        // db1 deletes the second music chunk before db0 gives it its vector.
        update_article_on("edited", &body(1, "music"), Some("db1")),
        model_holds(false),
        vectors_written(Some("db0")),
        vectors_written(Some("db1")),
        connect(),
        // db1 wrote nothing of the rivers article, so only db0 can give its chunk a vector.
        sync(
            CHUNKS,
            vec![
                Text::reference("deleted_chunk"),
                Text::reference("live_chunk"),
            ],
            "db1",
        ),
        eventually(chunks_have_vectors(&after, Some("db1"))),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 3, showDeleted: true) {{
                    text sim: SIMILARITY(body_v: {{vector: [0, 0, 1]}})
                }} }}"
            )
            .into(),
            expected_data: json!({ CHUNKS: [
                { "text": paragraph(0, "music", true), "sim": 1.0 },
                { "text": paragraph(0, "rivers", true), "sim": 0.0 },
            ] }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}
