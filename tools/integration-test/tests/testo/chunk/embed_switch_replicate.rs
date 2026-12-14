//! Two-node chunk embedding switch convergence, peer activation, and late
//! old-generation chunk replacement (`defra.chunk.embed.switch.replicate`).

use integration_test::actions::{
    Actions, AddCollection, AddCollectionSubscription, AddReplicator, ConnectPeers, EmbeddingModel,
    GetCollections, NewNode, PatchCollection, Request, SetActiveCollectionVersion,
    SyncCollectionVersions, WaitForPeersEvents, MODEL_CAPTURE,
};
use integration_test::scenario::{captures, m, Common, Eventually, Text};
use serde_json::json;

use super::embed_support::{chunks_of, vectors_written};
use super::support::{add_article_on, body, on, without_default_node, CHUNKS};

fn eventually_on(node: &str) -> Common {
    Common {
        node: Some(node.to_owned()),
        eventually: Some(Eventually::default()),
        ..Default::default()
    }
}

fn node_configured_schema() -> Text {
    Text::concat([
        Text::from(
            r#"type Article {
                title: String
                body: String @chunk(maxChars: 64)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: ""#,
        ),
        Text::reference(MODEL_CAPTURE),
        Text::from(
            r#"") @index(vector: {dimensions: 3})
            }"#,
        ),
    ])
}

fn switch_on(node: &str, dimensions: u32, suffix: &str) -> Actions {
    let prefix = format!(
        r#"[
            {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Provider","value":"ollama"}},
            {{"op":"replace","path":"/{CHUNKS}/Indexes/1/KindDescription/Dimensions","value":{dimensions}}},
            {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Model","value":""#
    );
    PatchCollection {
        patch: Text::concat([
            Text::from(prefix),
            Text::reference(MODEL_CAPTURE),
            Text::from(format!(r#"{suffix}"}}]"#)),
        ]),
        common: on(Some(node)),
        ..Default::default()
    }
    .into()
}

fn setup_two_nodes(shift0: u32, shift1: u32) -> Vec<Actions> {
    let collections = vec!["Article".into(), CHUNKS.into()];
    vec![
        EmbeddingModel::default().into(),
        NewNode {
            network: true,
            embedding_shift: Some(shift0),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            embedding_shift: Some(shift1),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: node_configured_schema(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: node_configured_schema(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        WaitForPeersEvents {
            start: true,
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: collections.clone(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddCollectionSubscription {
            collections: collections.clone(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            collections: collections.clone(),
            target: "db1".into(),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
        AddReplicator {
            collections,
            target: "db0".into(),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn concurrent_switches_on_two_nodes_converge_to_one_chunk() {
    let mut actions = setup_two_nodes(0, 1);
    actions.extend([
        add_article_on(&body(1, "rivers"), "a0", Some("db0")),
        // A chunk's vector follows its write's commit on this branch.
        vectors_written(Some("db0")),
        // Wait for db1 to receive the gen-0 chunk.
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "_docID": m::nonempty(),
                    "text": chunks_of(1, "rivers")[0],
                    "body_v": [1.0, 0.0, 0.0],
                }]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
        // Both nodes independently run the same embedding switch with shifted
        // local models ([1, 0] on db0 vs [2, 1] on db1).
        switch_on("db0", 2, "-v2"),
        switch_on("db1", 2, "-v2"),
        // Both nodes derive the exact same VersionID and EmbeddingGeneration.
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            filtered: true,
            common: Common {
                node: Some("db0".into()),
                capture: captures([
                    ("v1_0", "/collections/0/VersionID"),
                    ("gen_0", "/collections/0/EmbeddingGeneration"),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            filtered: true,
            expected_data: json!({
                "collections": [m::object(json!({
                    "VersionID": Text::reference("v1_0"),
                    "EmbeddingGeneration": Text::reference("gen_0"),
                }))]
            }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        // Both nodes hold ONE chunk document under the exact same _docID.
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID text }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "_docID": m::nonempty(),
                    "text": chunks_of(1, "rivers")[0],
                }]
            }),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("c1_0", format!("/data/{CHUNKS}/0/_docID").as_str())]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID text }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "_docID": Text::reference("c1_0"),
                    "text": chunks_of(1, "rivers")[0],
                }]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn a_peer_activates_a_synced_embedding_switch_and_converges() {
    let mut actions = setup_two_nodes(0, 0);
    actions.extend([
        add_article_on(&body(1, "rivers"), "a0", Some("db0")),
        // A chunk's vector follows its write's commit on this branch.
        vectors_written(Some("db0")),
        Request {
            request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "text": chunks_of(1, "rivers")[0],
                    "body_v": [1.0, 0.0, 0.0],
                }]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
        // Only db0 switches via PatchCollection.
        switch_on("db0", 2, "-v2"),
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            filtered: true,
            common: Common {
                node: Some("db0".into()),
                capture: captures([("v1", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "_docID": m::nonempty(),
                    "body_v": [1.0, 0.0],
                }]
            }),
            common: Common {
                node: Some("db0".into()),
                capture: captures([("c1", format!("/data/{CHUNKS}/0/_docID").as_str())]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // db1 syncs the switched definition block and activates it.
        SyncCollectionVersions {
            version_ids: vec![Text::reference("v1")],
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("v1"),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        // db1 now holds the exact same single gen-1 chunk with 2-dim vector.
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "_docID": Text::reference("c1"),
                    "text": chunks_of(1, "rivers")[0],
                    "body_v": [1.0, 0.0],
                }]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.replicate")]
fn a_late_switching_peer_writes_an_old_chunk_that_is_replaced_on_arrival() {
    let mut actions = setup_two_nodes(0, 0);
    actions.extend([
        add_article_on(&body(1, "rivers"), "a0", Some("db0")),
        // A chunk's vector follows its write's commit on this branch.
        vectors_written(Some("db0")),
        Request {
            request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "text": chunks_of(1, "rivers")[0],
                    "body_v": [1.0, 0.0, 0.0],
                }]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
        // db0 switches to gen-1 (2-dim) FIRST while db1 stays on gen-0 (3-dim).
        switch_on("db0", 2, "-v2"),
        GetCollections {
            collection_name: Some(CHUNKS.into()),
            filtered: true,
            common: Common {
                node: Some("db0".into()),
                capture: captures([("v1", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // db1 (still on gen-0!) writes a new article about music; its gen-0
        // 3-dim chunk replicates to db0, which replaces it on arrival under gen-1!
        add_article_on(&body(1, "music"), "lateArticle", Some("db1")),
        // db1 owes that chunk its own vector before its blocks reach db0.
        vectors_written(Some("db1")),
        Request {
            request: format!(
                "query {{ {CHUNKS}(order: {{_alias: {{sim: DESC}}}}, limit: 4) {{
                    text body_v sim: SIMILARITY(body_v: {{vector: [0, 1]}})
                }} }}"
            )
            .into(),
            expected_data: json!({
                CHUNKS: [
                    { "text": chunks_of(1, "music")[0], "body_v": [0.0, 1.0], "sim": 1.0 },
                    { "text": chunks_of(1, "rivers")[0], "body_v": [1.0, 0.0], "sim": 0.0 },
                ]
            }),
            common: Common {
                node: Some("db0".into()),
                eventually: Some(Eventually::default()),
                unordered: vec![format!("/data/{CHUNKS}")],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // Capture both gen-1 chunk IDs on db0 (sorted by text).
        Request {
            request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text body_v }} }}")
                .into(),
            expected_data: json!({
                CHUNKS: [
                    { "_docID": m::nonempty(), "text": chunks_of(1, "music")[0], "body_v": [0.0, 1.0] },
                    { "_docID": m::nonempty(), "text": chunks_of(1, "rivers")[0], "body_v": [1.0, 0.0] },
                ]
            }),
            common: Common {
                node: Some("db0".into()),
                capture: captures([
                    ("id_music", format!("/data/{CHUNKS}/0/_docID").as_str()),
                    ("id_rivers", format!("/data/{CHUNKS}/1/_docID").as_str()),
                ]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // Now db1 switches late via SyncCollectionVersions + SetActiveCollectionVersion!
        SyncCollectionVersions {
            version_ids: vec![Text::reference("v1")],
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("v1"),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
        // Both nodes converge to the exact same two gen-1 chunks with identical IDs!
        Request {
            request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text body_v }} }}")
                .into(),
            expected_data: json!({
                CHUNKS: [
                    { "_docID": Text::reference("id_music"), "text": chunks_of(1, "music")[0], "body_v": [0.0, 1.0] },
                    { "_docID": Text::reference("id_rivers"), "text": chunks_of(1, "rivers")[0], "body_v": [1.0, 0.0] },
                ]
            }),
            common: eventually_on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS}(order: {{text: ASC}}) {{ _docID text body_v }} }}")
                .into(),
            expected_data: json!({
                CHUNKS: [
                    { "_docID": Text::reference("id_music"), "text": chunks_of(1, "music")[0], "body_v": [0.0, 1.0] },
                    { "_docID": Text::reference("id_rivers"), "text": chunks_of(1, "rivers")[0], "body_v": [1.0, 0.0] },
                ]
            }),
            common: on(Some("db0")),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}
