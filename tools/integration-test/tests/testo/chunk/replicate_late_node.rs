//! A node that merges two peers' edits after the others did holds the same
//! chunks, ID for ID (`defra.chunk.replicate.late_node`).

use std::ops::Range;

use integration_test::actions::{
    Actions, AddCollection, AddReplicator, ConnectPeers, NewNode, Request, WaitForPeersEvents,
    WaitForSync,
};
use integration_test::m;
use integration_test::scenario::Text;
use serde_json::{json, Value};

use super::replicate_concurrent::{connect, sync, two_nodes};
use super::support::{
    add_article_on, eventually, on, texts, update_article_on, without_default_node, CHUNKS, SCHEMA,
};

/// How many chunks the winning text has.
const WINNER_CHUNKS: usize = 4;

fn text(topics: &[&str]) -> String {
    let paragraphs: Vec<String> = topics
        .iter()
        .enumerate()
        .map(|(i, topic)| format!("Paragraph {i} is about {topic} and nothing else."))
        .collect();
    format!("# Reading a tide table\n\n{}", paragraphs.join("\n\n"))
}

fn start() -> String {
    text(&["tides", "moons", "charts"])
}

// "winds" sorts after "moons", so this text wins the tie with south's.
fn north() -> String {
    text(&["tides", "winds", "charts"])
}

fn south() -> String {
    text(&["tides", "moons", "maps"])
}

/// `node` shows `text` and exactly its chunks, in text order, each `_docID`
/// named `<prefix><i>` so another node's read must match it.
fn same_ids(node: &str, text: &str, prefix: &str) -> Actions {
    same_ids_as(node, text, &vec![prefix; texts(text).len()])
}

/// [`same_ids`] with a prefix for each chunk.
fn same_ids_as(node: &str, text: &str, prefixes: &[&str]) -> Actions {
    let mut chunks = texts(text);
    chunks.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    let rows: Vec<Value> = chunks
        .into_iter()
        .zip(prefixes)
        .enumerate()
        .map(|(i, (chunk, prefix))| {
            json!({ "_docID": m::same(&format!("{prefix}{i}")), "text": chunk })
        })
        .collect();
    eventually(
        Request {
            request: format!(
                "query {{ Article {{ body }} {CHUNKS}(order: {{text: ASC}}) {{ _docID text }} }}"
            )
            .into(),
            expected_data: json!({ "Article": [{ "body": text }], CHUNKS: rows }),
            common: on(Some(node)),
            ..Default::default()
        }
        .into(),
    )
}

fn third_node() -> Vec<Actions> {
    vec![
        NewNode {
            network: true,
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: SCHEMA.into(),
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
    ]
}

/// Waits until db2 holds the blocks of each chunk db1 moved from start's
/// commit to north's. db2 holds those texts under start's commit, so they are
/// the documents it must have before north arrives; north's new chunk db2 cuts
/// under north's commit itself. A chunk naming a commit db2 has not merged is
/// not listed there, so its commits are what show it arrived.
fn moved_chunks_reach_db2() -> Vec<Actions> {
    let mut sorted = texts(&north());
    sorted.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    let started = texts(&start());
    let moved: Vec<usize> = (0..sorted.len())
        .filter(|i| started.contains(&sorted[*i]))
        .collect();
    let mut common = on(Some("db1"));
    common.capture = moved
        .iter()
        .map(|i| (format!("moved{i}"), format!("/data/{CHUNKS}/{i}/_docID")))
        .collect();
    let mut actions: Vec<Actions> = vec![Request {
        request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID }} }}").into(),
        common,
        ..Default::default()
    }
    .into()];
    actions.extend(moved.iter().map(|i| {
        eventually(
            Request {
                request: Text::concat([
                    Text::from(r#"query { _commits(docID: ""#),
                    Text::reference(&format!("moved{i}")),
                    Text::from(r#"") { cid } }"#),
                ]),
                expected_data: json!({ "_commits": m::nonempty() }),
                common: on(Some("db2")),
                ..Default::default()
            }
            .into(),
        )
    }));
    actions
}

fn replicate(from: &str, collections: &[&str]) -> Actions {
    AddReplicator {
        target: "db2".into(),
        collections: collections.iter().map(|name| (*name).to_owned()).collect(),
        common: on(Some(from)),
        ..Default::default()
    }
    .into()
}

/// Names `node`'s chunks, in text order, and the commit each one starts with.
fn read_winners_chunks(node: &str) -> Actions {
    let mut common = on(Some(node));
    common.capture = (0..WINNER_CHUNKS)
        .flat_map(|i| {
            let row = format!("/data/{CHUNKS}/{i}");
            [
                (format!("chunk{i}"), format!("{row}/_docID")),
                (format!("commit{i}"), format!("{row}/_version/0/cid")),
            ]
        })
        .collect();
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID _version {{ cid }} }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: m::length(WINNER_CHUNKS as u64) }),
        common,
        ..Default::default()
    }
    .into()
}

// A push and a sync can end before the chunks merge, so only the merges give an order.
fn merged_winners_chunks(node: &str, chunks: Range<usize>) -> Vec<Actions> {
    chunks
        .map(|i| {
            WaitForSync {
                doc_id: Some(Text::reference(&format!("chunk{i}"))),
                cid: Some(Text::reference(&format!("commit{i}"))),
                common: on(Some(node)),
                ..Default::default()
            }
            .into()
        })
        .collect()
}

/// db0 writes north and db1 south, apart from one start.
fn edits_apart(nodes: &[&str]) -> Vec<Actions> {
    let mut actions = two_nodes(false);
    if nodes.contains(&"db2") {
        actions.extend(third_node());
    }
    // Unsigned, the same create gives the same document on every node.
    for node in nodes {
        let capture = if *node == "db0" {
            "article".into()
        } else {
            format!("copy_{node}")
        };
        actions.push(add_article_on(&start(), &capture, Some(node)));
    }
    actions.extend([
        update_article_on("article", &north(), Some("db0")),
        update_article_on("article", &south(), Some("db1")),
        connect(),
    ]);
    actions
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.late_node")]
fn a_node_that_joins_after_a_merge_holds_the_same_chunks() {
    let mut actions = edits_apart(&["db0", "db1"]);
    actions.extend([
        sync("Article", vec![Text::reference("article")], "db0"),
        sync("Article", vec![Text::reference("article")], "db1"),
        same_ids("db0", &north(), "merged"),
        same_ids("db1", &north(), "merged"),
    ]);
    actions.extend(third_node());
    actions.extend([
        replicate("db0", &[]),
        replicate("db1", &[]),
        same_ids("db2", &north(), "merged"),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.late_node")]
fn a_node_that_gets_the_winners_chunks_before_each_edit_holds_the_same_chunks() {
    let mut actions = edits_apart(&["db0", "db1", "db2"]);
    actions.extend([
        // Only db1 merges, so it alone makes the chunks under north's commit.
        sync("Article", vec![Text::reference("article")], "db1"),
        same_ids("db1", &north(), "merged"),
        read_winners_chunks("db1"),
        // db2 gets those chunks, then north alone, then south.
        replicate("db1", &[CHUNKS]),
    ]);
    actions.extend(moved_chunks_reach_db2());
    actions.extend(merged_winners_chunks("db2", 0..WINNER_CHUNKS));
    actions.extend([
        replicate("db0", &["Article"]),
        same_ids("db2", &north(), "merged"),
        sync("Article", vec![Text::reference("article")], "db2"),
        same_ids("db2", &north(), "merged"),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.late_node")]
fn a_node_that_gets_the_winners_chunks_around_the_winning_edit_ends_with_the_same_chunks() {
    let chunks = |range: Range<usize>| {
        range
            .map(|i| Text::reference(&format!("chunk{i}")))
            .collect()
    };
    let mut actions = edits_apart(&["db0", "db1", "db2"]);
    actions.extend([
        sync("Article", vec![Text::reference("article")], "db1"),
        same_ids("db1", &north(), "merged"),
        read_winners_chunks("db1"),
        same_ids("db0", &north(), "north"),
        ConnectPeers {
            target: "db1".into(),
            common: on(Some("db2")),
            ..Default::default()
        }
        .into(),
        sync(CHUNKS, chunks(0..2), "db2"),
    ]);
    actions.extend(merged_winners_chunks("db2", 0..2));
    // The chunks db2 lacks when north merges stay as db0 holds them, and come too late.
    let halfway = same_ids_as("db2", &north(), &["merged", "merged", "north", "north"]);
    actions.extend([
        replicate("db0", &["Article"]),
        halfway.clone(),
        sync(CHUNKS, chunks(2..WINNER_CHUNKS), "db2"),
        halfway,
        sync("Article", vec![Text::reference("article")], "db2"),
        same_ids("db2", &north(), "merged"),
    ]);
    without_default_node(actions).execute();
}
