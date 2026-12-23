//! Three browser nodes in one WASM instance, linked by hand: the core of
//! the native eventually consistent demo
//! (`tools/integration-test/tests/testo/acp/dac/p2p/eventually_consistent_demo.rs`)
//! with every bundle and block carried by the test instead of a network.
//!
//! - O owns the policy, the collection and the note.
//! - W is granted `writer`; it is left out and keeps writing.
//! - F is a finalizer, and is granted `writer` while W is away.
//!
//! Runs under node: no browser API is needed by an in-memory node.

#![cfg(target_arch = "wasm32")]

use defra_wasm::DefraClient;
use serde_json::{json, Value};
use wasm_bindgen::JsValue;
use wasm_bindgen_test::*;

const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: finalizer
    types:
    - actor
  permissions:
  - name: read
    expr: writer + finalizer
  - name: share
    expr: writer + finalizer
  - name: decrypt
    expr: writer + finalizer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

/// The revision O publishes while W is away: a `reviewer` who reads.
const REVISION: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: finalizer
    types:
    - actor
  - name: reviewer
    types:
    - actor
  permissions:
  - name: read
    expr: writer + finalizer + reviewer
  - name: share
    expr: writer + finalizer + reviewer
  - name: decrypt
    expr: writer + finalizer + reviewer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

fn value(js: JsValue) -> Value {
    serde_wasm_bindgen::from_value(js).expect("a JSON value")
}

/// A node in memory whose identity is the Ed25519 key of seed `seed`.
async fn node(seed: u8) -> DefraClient {
    let config = serde_wasm_bindgen::to_value(&json!({
        "store": "memory",
        "nodeKey": hex::encode([seed; 32]),
        "nodeKeyType": "ed25519",
    }))
    .unwrap();
    DefraClient::create(config).await.unwrap()
}

fn did(node: &DefraClient) -> String {
    node.node_did().expect("the node has an identity")
}

/// `request`'s data on `node`, which must not fail.
async fn request(node: &DefraClient, request: &str) -> Value {
    let response = value(
        node.exec_request(request, JsValue::UNDEFINED)
            .await
            .unwrap(),
    );
    assert!(
        response["gql"]["errors"].is_null(),
        "{request}: {}",
        response["gql"]["errors"]
    );
    response["gql"]["data"].clone()
}

/// The note's text as `node` reads it, after the judgements it owes.
async fn text(node: &DefraClient) -> Value {
    node.await_judgements().await.unwrap();
    request(node, "query { Notes { text } }").await["Notes"].clone()
}

async fn write(node: &DefraClient, doc: &str, text: &str) {
    request(
        node,
        &format!(
            r#"mutation {{ update_Notes(docID: "{doc}", input: {{text: "{text}"}}) {{ text }} }}"#
        ),
    )
    .await;
}

/// One policy exchange between `a` and `b`, both ways: each sends what the
/// other's heads do not reach.
async fn exchange(a: &DefraClient, b: &DefraClient, policy: &str) {
    for (from, to) in [(a, b), (b, a)] {
        let known = to.policy_log_heads(policy).await.unwrap();
        if let Some(bundle) = from
            .export_policy_bundle(policy, Some(known))
            .await
            .unwrap()
        {
            let received = value(to.import_policy_bundle(bundle).await.unwrap());
            assert_eq!(received["Rejected"], json!([]), "{received}");
        }
    }
}

/// `from` pushes the note to `to`; the outcome of each composite.
async fn push(from: &DefraClient, to: &DefraClient, doc: &str) -> Value {
    let carried = from.export_document("Notes", doc, &did(to)).await.unwrap();
    value(to.import_document(carried, Some(did(from))).await.unwrap())
}

/// `a` and `b` replicate both ways: the policy, then the note.
async fn sync(a: &DefraClient, b: &DefraClient, policy: &str, doc: &str) {
    exchange(a, b, policy).await;
    push(a, b, doc).await;
    push(b, a, doc).await;
}

fn held(node: &DefraClient) -> u64 {
    value(node.access_waits().unwrap())["held"]
        .as_u64()
        .unwrap()
}

async fn operations(node: &DefraClient, policy: &str) -> Vec<Value> {
    value(node.relationship_operations(policy).await.unwrap())
        .as_array()
        .cloned()
        .unwrap()
}

async fn revisions(node: &DefraClient, policy: &str) -> usize {
    value(node.dac_policy_revisions(policy).await.unwrap())
        .as_array()
        .unwrap()
        .len()
}

/// Whether each of the note's composites counts, sorted: `true` for void.
async fn verdicts(node: &DefraClient, doc: &str) -> Vec<bool> {
    node.await_judgements().await.unwrap();
    let data = request(
        node,
        &format!(
            r#"query {{ _commits(docID: "{doc}", showVoid: true, filter: {{fieldName: {{_eq: "_C"}}}}) {{ void }} }}"#
        ),
    )
    .await;
    let mut void: Vec<bool> = data["_commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|commit| commit["void"].as_bool().unwrap())
        .collect();
    void.sort();
    void
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.wasm.acp.node")]
#[mantra_macros::req_test("defra.wasm.acp.policies")]
#[mantra_macros::req_test("defra.wasm.acp.relationships")]
#[mantra_macros::req_test("defra.wasm.acp.documents")]
#[mantra_macros::req_test("defra.wasm.acp.link")]
async fn three_nodes_that_worked_apart_converge() {
    let (mut o, mut w, mut f) = (node(20).await, node(21).await, node(22).await);
    assert_eq!(
        o.did(),
        o.node_did(),
        "a client with only a node key acts as its node"
    );
    assert!(!o.auto_finalize().unwrap());

    // O publishes the policy and defines Notes; W and F take its version.
    let policy = value(o.add_dac_policy(POLICY).await.unwrap())["PolicyID"]
        .as_str()
        .unwrap()
        .to_owned();
    o.add_collection(&format!(
        r#"type Notes @policy(id: "{policy}", resource: "note") {{ text: String }}"#
    ))
    .await
    .unwrap();
    let version = value(o.get_collections().unwrap())
        .as_array()
        .unwrap()
        .iter()
        .find(|collection| collection["Name"] == "Notes")
        .unwrap()["VersionID"]
        .as_str()
        .unwrap()
        .to_owned();
    for peer in [&mut w, &mut f] {
        let unused = peer
            .import_policy_bundle(
                o.export_policy_bundle(&policy, None)
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            unused.to_string(),
            format!("ACP error: policy {policy} is not used by this node")
        );
        let carried = o.export_collection_version(&version).await.unwrap();
        peer.import_collection_version(carried).await.unwrap();
        peer.set_active_collection_version(&version, None)
            .await
            .unwrap();
        exchange(&o, peer, &policy).await;
    }

    // O creates the note and grants W `writer` and F `finalizer`.
    let created = request(
        &o,
        r#"mutation { create_Notes(input: {text: "draft"}) { _docID } }"#,
    )
    .await;
    let doc = created["create_Notes"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    for (relation, peer) in [("writer", &w), ("finalizer", &f)] {
        let granted = o
            .add_dac_actor_relationship("Notes", &doc, relation, &did(peer))
            .await
            .unwrap();
        assert_eq!(value(granted), json!({ "ExistedAlready": false }));
    }
    sync(&o, &w, &policy, &doc).await;
    sync(&o, &f, &policy, &doc).await;
    assert_eq!(text(&w).await, json!([{ "text": "draft" }]));
    let heads = value(w.document_heads("Notes").await.unwrap());
    assert_eq!(heads[0]["docID"], json!(doc), "{heads}");
    assert_eq!(heads[0]["heads"].as_array().unwrap().len(), 1, "{heads}");

    // A node that may not read the note is not served it; a block whose
    // bytes are not the ones its CID names is refused.
    let stranger = node(23).await;
    let refused = o
        .export_document("Notes", &doc, &did(&stranger))
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        format!(
            "Link error: document {doc} is not served to {}: it may not read it here",
            did(&stranger)
        )
    );
    let forged = o.export_document("Notes", &doc, &did(&w)).await.unwrap();
    let blocks = js_sys::Reflect::get(&forged, &"blocks".into()).unwrap();
    let first = js_sys::Reflect::get(&blocks, &0.into()).unwrap();
    let cid = js_sys::Reflect::get(&first, &"cid".into())
        .unwrap()
        .as_string()
        .unwrap();
    let altered = js_sys::Uint8Array::from(&[1u8, 2, 3][..]);
    js_sys::Reflect::set(&first, &"data".into(), &altered).unwrap();
    assert_eq!(
        w.import_document(forged, None)
            .await
            .unwrap_err()
            .to_string(),
        format!("Link error: carried block {cid} is not the block its CID names")
    );

    // W writes; everyone sees it.
    write(&w, &doc, "w1").await;
    sync(&w, &o, &policy, &doc).await;
    sync(&w, &f, &policy, &doc).await;
    assert_eq!(text(&o).await, json!([{ "text": "w1" }]));
    assert_eq!(text(&f).await, json!([{ "text": "w1" }]));

    // W is left out and keeps writing.
    write(&w, &doc, "w2").await;

    // O stamps W's first write, revokes W, grants F; F writes.
    let stamp = value(o.finalize_document("Notes", &doc).await.unwrap());
    assert!(stamp["CID"].is_string(), "{stamp}");
    let revoked = o
        .delete_dac_actor_relationship("Notes", &doc, "writer", &did(&w))
        .await
        .unwrap();
    assert_eq!(value(revoked), json!({ "RecordFound": true }));
    o.add_dac_actor_relationship("Notes", &doc, "writer", &did(&f))
        .await
        .unwrap();
    sync(&o, &f, &policy, &doc).await;
    assert_eq!(operations(&f, &policy).await.len(), 5);
    write(&f, &doc, "f1").await;
    sync(&f, &o, &policy, &doc).await;

    // O revises the policy, bumps Notes to it and grants W `reviewer`.
    let revision = value(
        o.publish_dac_policy_revision(&policy, REVISION, None)
            .await
            .unwrap(),
    );
    let revision = revision["CID"].as_str().unwrap().to_owned();
    let bumped = value(
        o.bump_collection("Notes", Some(revision.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(bumped["Revision"], json!(revision), "{bumped}");
    o.add_dac_actor_relationship("Notes", &doc, "reviewer", &did(&w))
        .await
        .unwrap();
    sync(&o, &f, &policy, &doc).await;

    // W, not knowing, writes again. Each side sees its own view.
    write(&w, &doc, "w3").await;
    assert_eq!(text(&o).await, json!([{ "text": "f1" }]));
    assert_eq!(text(&f).await, json!([{ "text": "f1" }]));
    assert_eq!(text(&w).await, json!([{ "text": "w3" }]));
    assert_eq!(revisions(&o, &policy).await, 2);
    assert_eq!(revisions(&w, &policy).await, 1);

    // W meets F first: F's write, pinning O's grant to F, reaches W before
    // O's operations do, and waits for them.
    let before = held(&w);
    let pushed = push(&f, &w, &doc).await;
    assert!(
        held(&w) > before,
        "F's write waits on W for the operations it pins: {pushed}"
    );
    assert!(
        value(w.access_waits().unwrap())["waiting"]
            .as_u64()
            .unwrap()
            > 0
    );
    let waiting = operations(&w, &policy).await;
    assert_eq!(waiting.len(), 3, "W holds what it held before: {waiting:?}");
    sync(&w, &f, &policy, &doc).await;
    assert_eq!(text(&w).await, json!([{ "text": "f1" }]));

    // Then O.
    sync(&w, &o, &policy, &doc).await;
    sync(&o, &f, &policy, &doc).await;

    // Converged: the same operations, revisions, relationships and note
    // everywhere; W's stamped write stays, its writes after the revocation
    // it had not seen are void, and F's write counts.
    let view = value(o.relationships(&policy).await.unwrap());
    let expected_tuples = json!([
        { "Object": doc, "Relation": "finalizer", "Subject": { "Actor": did(&f) } },
        { "Object": doc, "Relation": "reviewer", "Subject": { "Actor": did(&w) } },
        { "Object": doc, "Relation": "writer", "Subject": { "Actor": did(&f) } },
    ]);
    let mut tuples = view["Tuples"].as_array().unwrap().clone();
    tuples.sort_by_key(|tuple| tuple["Relation"].as_str().unwrap().to_owned());
    assert_eq!(json!(tuples), expected_tuples, "{view}");
    for node in [&o, &w, &f] {
        let held = operations(node, &policy).await;
        assert_eq!(held.len(), 7, "{held:?}");
        assert!(held.iter().all(|op| op["State"] == "valid"), "{held:?}");
        let revisions = value(node.dac_policy_revisions(&policy).await.unwrap());
        assert!(
            revisions
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["CID"] == json!(revision) && r["State"] == "current"),
            "{revisions}"
        );
        assert_eq!(value(node.relationships(&policy).await.unwrap()), view);
        assert_eq!(text(node).await, json!([{ "text": "f1" }]));
        assert_eq!(
            verdicts(node, &doc).await,
            vec![false, false, false, false, true, true]
        );
    }
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.wasm.acp.node")]
async fn a_node_takes_only_the_stores_it_knows_and_stamps_when_asked() {
    let refused =
        DefraClient::create(serde_wasm_bindgen::to_value(&json!({ "store": "disk" })).unwrap())
            .await
            .err()
            .unwrap();
    assert_eq!(
        refused.to_string(),
        "Invalid argument: unsupported store 'disk': expected 'memory', or no store for the origin-private filesystem"
    );
    let stamping = DefraClient::create(
        serde_wasm_bindgen::to_value(&json!({
            "store": "memory",
            "nodeKey": hex::encode([30; 32]),
            "autoFinalize": true,
        }))
        .unwrap(),
    )
    .await
    .unwrap();
    assert!(stamping.auto_finalize().unwrap());
    let anonymous =
        DefraClient::create(serde_wasm_bindgen::to_value(&json!({ "store": "memory" })).unwrap())
            .await
            .unwrap();
    assert_eq!(anonymous.node_did(), None);
    assert_eq!(anonymous.did(), None);
}

/// The blocks `node` stores of `doc`, by CID.
async fn blocks(node: &DefraClient, doc: &str) -> (Value, Vec<Value>) {
    node.await_judgements().await.unwrap();
    let graph = value(node.document_blocks("Notes", doc).await.unwrap());
    let blocks = graph["blocks"].as_array().unwrap().clone();
    (graph, blocks)
}

fn block<'b>(blocks: &'b [Value], cid: &str) -> &'b Value {
    blocks
        .iter()
        .find(|block| block["cid"] == cid)
        .unwrap_or_else(|| panic!("{cid} is not among {blocks:?}"))
}

async fn head(node: &DefraClient, doc: &str) -> String {
    let heads = value(node.document_heads("Notes").await.unwrap());
    let entry = heads
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["docID"] == doc)
        .unwrap()
        .clone();
    entry["heads"][0].as_str().unwrap().to_owned()
}

#[wasm_bindgen_test]
#[mantra_macros::req_test("defra.wasm.acp.inspect")]
async fn a_node_says_why_each_block_has_its_state() {
    let (mut o, w) = (node(30).await, node(31).await);
    let policy = value(o.add_dac_policy(POLICY).await.unwrap())["PolicyID"]
        .as_str()
        .unwrap()
        .to_owned();
    o.add_collection(&format!(
        r#"type Notes @policy(id: "{policy}", resource: "note") {{ text: String }}"#
    ))
    .await
    .unwrap();
    let genesis = value(o.dac_policy_revisions(&policy).await.unwrap())[0]["CID"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        o.dac_policy_revision_body(&policy, &genesis).await.unwrap(),
        POLICY
    );
    let version = value(o.get_collections().unwrap())[0]["VersionID"]
        .as_str()
        .unwrap()
        .to_owned();
    w.import_collection_version(o.export_collection_version(&version).await.unwrap())
        .await
        .unwrap();
    w.set_active_collection_version(&version, None)
        .await
        .unwrap();
    let created = request(
        &o,
        r#"mutation { create_Notes(input: {text: "draft"}) { _docID } }"#,
    )
    .await;
    let doc = created["create_Notes"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    o.add_dac_actor_relationship("Notes", &doc, "writer", &did(&w))
        .await
        .unwrap();
    let bundle = o
        .export_policy_bundle(&policy, None)
        .await
        .unwrap()
        .unwrap();
    let described = value(o.describe_policy_bundle(bundle).unwrap());
    assert_eq!(described["Revisions"], 1, "{described}");
    assert_eq!(described["Operations"], 2, "{described}");
    sync(&o, &w, &policy, &doc).await;

    // W writes, then asks to finalize as a writer: refused, nothing written.
    // W's next write is tentative.
    write(&w, &doc, "w1").await;
    let w1 = head(&w, &doc).await;
    push(&w, &o, &doc).await;
    let refused = w.finalize_document("Notes", &doc).await.unwrap_err();
    assert!(
        refused.to_string().contains(&format!(
            "the stamp of document {doc} by {} is refused: its author does not finalize the document in the relationship log",
            did(&w)
        )),
        "{refused}"
    );
    assert_eq!(head(&w, &doc).await, w1, "nothing written");
    write(&w, &doc, "w2").await;
    let finalized = head(&w, &doc).await;
    let (_, on_w) = blocks(&w, &doc).await;
    let tentative = block(&on_w, &finalized);
    assert_eq!(tentative["state"], "valid", "{tentative}");
    assert_eq!(tentative["stamp"], false, "{tentative}");
    assert_eq!(tentative["hasData"], true, "{tentative}");
    assert_eq!(tentative["finalizerInPin"], false, "{tentative}");
    assert!(
        tentative["reason"]
            .as_str()
            .unwrap()
            .contains("It is not a stamp"),
        "{tentative}"
    );

    // O stamps w1 and revokes W; W's w2 comes after.
    let (_, on_o) = blocks(&o, &doc).await;
    assert_eq!(block(&on_o, &w1)["state"], "valid");
    request(&o, "query { Notes { text } }").await;
    let stamp = value(o.finalize_document("Notes", &doc).await.unwrap())["CID"]
        .as_str()
        .unwrap()
        .to_owned();
    o.delete_dac_actor_relationship("Notes", &doc, "writer", &did(&w))
        .await
        .unwrap();
    push(&w, &o, &doc).await;
    let (graph, on_o) = blocks(&o, &doc).await;
    assert_eq!(graph["exists"], true);
    assert_eq!(graph["finalCreate"], true);
    assert_eq!(block(&on_o, &stamp)["stamp"], true);
    let vouched = block(&on_o, &w1);
    assert_eq!(vouched["state"], "valid", "{vouched}");
    assert_eq!(vouched["writerInLog"], false, "{vouched}");
    assert!(
        vouched["reason"]
            .as_str()
            .unwrap()
            .starts_with("valid and final"),
        "{vouched}"
    );
    let unvouched = block(&on_o, &finalized);
    assert_eq!(unvouched["state"], "void", "{unvouched}");
    assert!(
        unvouched["reason"]
            .as_str()
            .unwrap()
            .contains("does not hold the write permission in the whole log"),
        "{unvouched}"
    );

    // O grants W writer again and writes on top; W holds that block back
    // until the grant arrives. O's block is a stamp whose view accepts W as
    // a writer again, so it vouches for w2 beneath it.
    o.add_dac_actor_relationship("Notes", &doc, "writer", &did(&w))
        .await
        .unwrap();
    write(&o, &doc, "o2").await;
    let o2 = head(&o, &doc).await;
    let pushed = push(&o, &w, &doc).await;
    let held = value(w.document_blocks("Notes", &doc).await.unwrap())["heldBack"].clone();
    assert!(
        held.as_array()
            .unwrap()
            .iter()
            .any(|h| h["cid"] == o2 && h["awaiting"][0]["kind"] == "operation"),
        "{held}; pushed {pushed}"
    );
    assert_eq!(value(w.held_back_blocks().await.unwrap()), held);
    exchange(&o, &w, &policy).await;
    let (graph, on_w) = blocks(&w, &doc).await;
    assert_eq!(graph["heldBack"], json!([]), "{graph}");
    assert_eq!(block(&on_w, &o2)["state"], "valid");
    let revived = block(&on_w, &finalized);
    assert_eq!(revived["state"], "valid", "{revived}");
    assert_eq!(revived["beneathStamp"], true, "{revived}");
}
