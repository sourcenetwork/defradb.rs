//! A collection subscription carries the parent's chunks (`defra.chunk.replicate.subscription`).
//!
//! A receiver hears a write on the collection's topic, so a chunk's head, announced on the chunk
//! collection's topic, reaches it only when its subscription names that collection too. The pinc
//! adapter must expand the names before it subscribes.

use integration_test::actions::shared::{EventType, Topic};
use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddDoc, ConnectPeers,
    DeleteCollectionSubscription, GetCollections, ListP2PCollections, NewNode, Request, UpdateDoc,
    WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::embed_support::{
    chunks_have_vectors, chunks_of, embedded_schema, embedding_input, model_embedded,
    vectors_written,
};
use super::support::{body, chunks_are_listed, eventually, on, read_chunks, CHUNKS, SCHEMA};

/// The paragraphs of the article's first text, one chunk each, and what they
/// are about: a word the test's model counts, so the chunks' vectors are not zero.
const PARAGRAPHS: usize = 4;
const TOPIC: &str = "music";

/// `db1` lists exactly the subscriptions `names`: the parent's chunk
/// collection rides along with it.
fn listed(names: &[&str]) -> Actions {
    let items: Vec<serde_json::Value> = names.iter().map(|name| json!(name)).collect();
    ListP2PCollections {
        expected_data: json!({ "collections": m::unordered(serde_json::Value::Array(items)) }),
        common: on(Some("db1")),
        ..Default::default()
    }
    .into()
}

/// A collection apart from `Article`, which `db1` stays subscribed to so a
/// write to it shows `db1` still hears `db0`.
const NOTE: &str = "type Note {\n    text: String\n}";

/// Two connected nodes that both hold the collections `sdl` declares, with
/// `db1` subscribed to the collections `subscribe` names.
fn subscribed_pair(sdl: Text, subscribe: &[&str]) -> Vec<Actions> {
    let names: Vec<String> = subscribe.iter().map(|name| (*name).to_owned()).collect();
    let mut actions: Vec<Actions> = Vec::new();
    for node in ["db0", "db1"] {
        actions.push(
            NewNode {
                network: true,
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in ["db0", "db1"] {
        actions.push(
            AddCollection {
                sdl: sdl.clone(),
                common: on(Some(node)),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        WaitForPeersEvents {
            start: true,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        WaitForPeersEvents {
            start: true,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        ConnectPeers {
            target: "db0".into(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    );
    actions.push(
        AddCollectionSubscription {
            collections: names,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    );
    actions
}

fn add_article() -> Actions {
    let mut common = on(Some("db0"));
    common.retry = true;
    common.capture = captures([("article", "/docID")]);
    AddDoc {
        collection: "Article".into(),
        doc_map: Some(json!({ "title": "t", "body": body(PARAGRAPHS, TOPIC) })),
        common,
        ..Default::default()
    }
    .into()
}

/// Names `capture` the topic of collection `name` on `db0`: its collection ID.
fn topic_of(name: &str, capture: &str) -> Actions {
    let mut common = on(Some("db0"));
    common.capture = captures([(capture, "/collections/0/CollectionID")]);
    GetCollections {
        collection_name: Some(name.into()),
        common,
        ..Default::default()
    }
    .into()
}

/// `db0` sees `db1` join, or leave, the topics of `Article` and of its chunks.
fn db1_on_article_topics(event: EventType) -> Actions {
    WaitForPeersEvents {
        topics: Some(Vec::from(["articleTopic", "chunkTopic"].map(|capture| {
            Topic {
                topic: Text::reference(capture),
                peers: vec!["db1".into()],
            }
        }))),
        event_type: Some(event),
        common: on(Some("db0")),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.subscription")]
fn a_subscription_to_the_parent_carries_its_chunks() {
    let chunks = chunks_of(PARAGRAPHS, TOPIC);
    let inputs: Vec<String> = chunks.iter().map(|chunk| embedding_input(chunk)).collect();
    let mut actions = vec![model_embedded(&[])];
    actions.extend(subscribed_pair(embedded_schema(None), &["Article"]));
    actions.extend([
        listed(&["Article", CHUNKS]),
        add_article(),
        read_chunks("created", PARAGRAPHS, Some("db0")),
        // A chunk is embedded after its write commits, so `db0` embeds once the
        // write is in before `db1` can carry the vectors.
        vectors_written(Some("db0")),
        // A merge of the parent makes no chunk of an embedded field: only the
        // writer's model gives a chunk its vector. So `db1`'s chunks, with
        // `db0`'s vectors, came on the chunk topic.
        eventually(chunks_are_listed("created", PARAGRAPHS, Some("db1"))),
        eventually(chunks_have_vectors(&chunks, Some("db1"))),
        // The model embedded each chunk once, for `db0`'s write.
        model_embedded(&inputs),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.subscription")]
fn removing_the_parent_subscription_stops_its_chunks() {
    let mut actions = subscribed_pair(format!("{SCHEMA}\n\n{NOTE}").into(), &["Article", "Note"]);
    actions.extend([
        listed(&["Article", CHUNKS, "Note"]),
        topic_of("Article", "articleTopic"),
        topic_of(CHUNKS, "chunkTopic"),
        // `db0` subscribes too, so it sees who is on the two topics.
        AddCollectionSubscription {
            collections: vec!["Article".into()],
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        db1_on_article_topics(EventType::Joined),
        add_article(),
        read_chunks("created", PARAGRAPHS, Some("db0")),
        eventually(chunks_are_listed("created", PARAGRAPHS, Some("db1"))),
        DeleteCollectionSubscription {
            collections: vec!["Article".into()],
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        listed(&["Note"]),
        // A chunk that never arrives raises no event on `db1`. `db0` sees
        // `db1` leave both topics before the edit: the hub no longer lists
        // `db1` on the chunk topic, so none of the edit's chunk heads,
        // announced after, is sent to it.
        db1_on_article_topics(EventType::Left),
        UpdateDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            doc_map: json!({ "body": body(2, "mountains") }),
            common: {
                let mut common = on(Some("db0"));
                common.retry = true;
                common
            },
            ..Default::default()
        }
        .into(),
        read_chunks("updated", 2, Some("db0")),
        // `db1` still hears `db0`: a note written after the edit merges there.
        AddDoc {
            collection: "Note".into(),
            doc_map: Some(json!({ "text": "after the edit" })),
            common: {
                let mut common = on(Some("db0"));
                common.retry = true;
                common.capture = captures([("note", "/docID")]);
                common
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Note { _version { cid } } }".into(),
            expected_data: json!({ "Note": m::length(1) }),
            common: {
                let mut common = on(Some("db0"));
                common.capture = captures([("noteHead", "/data/Note/0/_version/0/cid")]);
                common
            },
            ..Default::default()
        }
        .into(),
        WaitForSync {
            doc_id: Some(Text::reference("note")),
            cid: Some(Text::reference("noteHead")),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        chunks_are_listed("created", PARAGRAPHS, Some("db1")),
    ]);
    let mut case = TestCase::from_actions(actions);
    case.without_db = true;
    case.execute();
}
