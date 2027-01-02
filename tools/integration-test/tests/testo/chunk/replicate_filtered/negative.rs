//! A negative filter decides a chunk by its parent
//! (`defra.chunk.replicate.filtered.negative`).
//!
//! The chunks are embedded: a node never makes an embedded chunk from a
//! merged text, so `db1` holds exactly the chunks `db0` sent it.

use integration_test::actions::{Actions, AddCollection, Close, NewNode, Start, EMBEDDING_CAPTURE};
use integration_test::scenario::Text;
use serde_json::json;

use super::{
    article, connect, filtered, later_article, peer_articles_are, public_body, replicator_with,
    restart, secret_body, started,
};
use crate::chunk::embed_support::{
    chunks_have_vectors, chunks_of, embedding_input, model_embedded, vectors_written,
};
use crate::chunk::support::{eventually, on};

fn schema() -> Text {
    Text::concat([
        Text::from(
            r#"type Article {
                kind: String @immutable
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], "#,
        ),
        Text::reference(EMBEDDING_CAPTURE),
        Text::from(
            r#") @index(vector: {dimensions: 3})
            }"#,
        ),
    ])
}

/// The model, then two started nodes that declare the embedded schema.
fn two_nodes(persistent: bool) -> Vec<Actions> {
    let mut actions = vec![model_embedded(&[])];
    for name in ["db0", "db1"] {
        actions.extend([
            NewNode {
                network: true,
                database_dir: persistent.then(String::new),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: schema(),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
            started(name),
        ]);
    }
    actions
}

/// A chunk has no `kind`, so on its own document no chunk passes this filter.
fn not_secret_replicator() -> Actions {
    replicator_with(json!({ "kind": { "_ne": "secret" } }))
}

/// `db1` holds exactly the public articles' chunks, with the vectors `db0`'s
/// model made, and only `db0` ever asked the model.
fn only_public_chunks_arrive() -> Vec<Actions> {
    let public = [chunks_of(3, "rivers"), chunks_of(1, "later")].concat();
    let asked: Vec<String> = [chunks_of(2, "lakes"), public.clone()]
        .concat()
        .iter()
        .map(|chunk| embedding_input(chunk))
        .collect();
    vec![
        eventually(chunks_have_vectors(&public, Some("db1"))),
        peer_articles_are(&["public", "public"]),
        model_embedded(&asked),
    ]
}

fn articles() -> [Actions; 2] {
    [
        article("secret", &secret_body()),
        article("public", &public_body()),
    ]
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.filtered.negative")]
fn a_negative_filter_ships_only_the_chunks_of_the_parents_it_matches() {
    let mut actions = two_nodes(false);
    actions.push(not_secret_replicator());
    actions.extend(articles());
    actions.push(later_article());
    actions.extend(only_public_chunks_arrive());
    filtered(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.filtered.negative")]
fn a_negative_filter_replays_only_the_chunks_of_the_parents_it_matches() {
    let mut actions = two_nodes(false);
    actions.extend(articles());
    actions.extend([not_secret_replicator(), later_article()]);
    actions.extend(only_public_chunks_arrive());
    filtered(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.filtered.negative")]
fn a_negative_filter_retries_only_the_chunks_of_the_parents_it_matches() {
    let mut actions = two_nodes(true);
    actions.extend([
        not_secret_replicator(),
        Close {
            keep_data: true,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(articles());
    // A restart in the middle of a request would ask the model again.
    actions.push(vectors_written(Some("db0")));
    // The restart drops the pushes still queued in memory, so only the stored retries are left.
    actions.extend(restart("db0"));
    actions.extend([
        Start {
            enable_nac: false,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        started("db1"),
        connect("db0", "db1"),
        later_article(),
    ]);
    actions.extend(only_public_chunks_arrive());
    filtered(actions).execute();
}
