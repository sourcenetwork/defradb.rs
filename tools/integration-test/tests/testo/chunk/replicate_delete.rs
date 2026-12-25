//! A parent delete replicates with its chunks, even when no chunk delete
//! reaches the peer (`defra.chunk.replicate.delete`).

use integration_test::actions::{Actions, DeleteDoc, Request, WaitForBlocks};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::json;

use super::replicate_concurrent::{connect, sync, two_nodes};
use super::support::{
    add_article_on, body, chunks_are_listed, eventually, no_chunks, on, read_chunks,
    replicated_pair, without_default_node, CHUNKS,
};

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.delete")]
fn a_parent_delete_replicates_with_its_chunks() {
    let mut actions = replicated_pair(&["Article", CHUNKS]);
    actions.extend([
        add_article_on(&body(4, "lakes"), "article", Some("db0")),
        read_chunks("created", 4, Some("db0")),
        eventually(chunks_are_listed("created", 4, Some("db1"))),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        eventually(
            Request {
                request: "query { Article { _docID } }".into(),
                expected_data: json!({ "Article": [] }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
        ),
        eventually(no_chunks(Some("db1"))),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.delete")]
fn a_merged_delete_removes_the_chunks_a_peer_made_itself() {
    let text = body(3, "lakes");
    let mut actions = two_nodes(false);
    actions.extend([
        add_article_on(&text, "article", Some("db0")),
        add_article_on(&text, "copy", Some("db1")),
        read_chunks("held", 3, Some("db1")),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // The chunk deletes went out while the nodes were apart, so only the article's arrives.
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        eventually(
            Request {
                request: "query { Article { _docID } }".into(),
                expected_data: json!({ "Article": [] }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
        ),
        eventually(no_chunks(Some("db1"))),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.delete.parent_only")]
fn a_parent_delete_ships_only_the_parents_delete_block() {
    let mut actions = replicated_pair(&["Article", CHUNKS]);
    actions.extend([
        add_article_on(&body(4, "lakes"), "article", Some("db0")),
        read_chunks("created", 4, Some("db0")),
        eventually(chunks_are_listed("created", 4, Some("db1"))),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        eventually(no_chunks(Some("db0"))),
        eventually(no_chunks(Some("db1"))),
        // Every chunk and the article were written once (height 1); the only
        // commit above height 1 is the parent's delete.
        Request {
            request: "query { _commits(filter: {height: {_gt: 1}}) { docID } }".into(),
            expected_data: json!({ "_commits": [{ "docID": Text::reference("article") }] }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.delete")]
fn a_peer_that_gets_the_parents_delete_first_ends_with_none() {
    let mut actions = two_nodes(false);
    actions.extend([
        add_article_on(&body(4, "lakes"), "article", Some("db0")),
        read_chunks("created", 4, Some("db0")),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        eventually(
            Request {
                request: "query { Article { _docID } }".into(),
                expected_data: json!({ "Article": [] }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
        ),
        eventually(no_chunks(Some("db1"))),
    ]);
    without_default_node(actions).execute();
}

/// Names the `text` block of each of the article's four chunks on db0
/// `chunk0` to `chunk3`.
fn name_chunk_blocks() -> Actions {
    Request {
        request: r#"query { _commits(filter: {fieldName: {_eq: "text"}}) { cid } }"#.into(),
        expected_data: json!({ "_commits": m::length(4) }),
        common: Common {
            capture: captures([
                ("chunk0", "/data/_commits/0/cid"),
                ("chunk1", "/data/_commits/1/cid"),
                ("chunk2", "/data/_commits/2/cid"),
                ("chunk3", "/data/_commits/3/cid"),
            ]),
            ..on(Some("db0"))
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.delete.late_chunk")]
fn a_late_chunk_block_of_a_deleted_parent_stays_hidden() {
    let mut actions = two_nodes(false);
    actions.extend([
        add_article_on(&body(4, "lakes"), "article", Some("db0")),
        read_chunks("created", 4, Some("db0")),
        name_chunk_blocks(),
        DeleteDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            common: Common {
                node: Some("db0".into()),
                retry: true,
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        // The four chunk blocks of body(4, "lakes") arrive on db1, but no
        // chunk is materialized.
        WaitForBlocks {
            cids: (0..4)
                .map(|i| Text::reference(&format!("chunk{i}")))
                .collect(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        eventually(
            Request {
                request: "query { Article { _docID } }".into(),
                expected_data: json!({ "Article": [] }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
        ),
        eventually(
            Request {
                request: "query { Article__body_chunk { _docID } }".into(),
                expected_data: json!({ "Article__body_chunk": [] }),
                common: on(Some("db1")),
                ..Default::default()
            }
            .into(),
        ),
    ]);
    without_default_node(actions).execute();
}
