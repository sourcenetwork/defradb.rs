//! A peer's chunk of a protected parent merges only from a signer who may update the parent
//! (`defra.chunk.replicate.protected`).

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, ConnectPeers,
    GenesisReadAccessSpec, NewNode, Request, SyncDocs, TxnBegin, TxnDiscard, WaitForBlocks,
    WaitForPeersEvents,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::ClientType;
use serde_json::{json, Value};

use super::support::{body, eventually, texts, without_default_node, CHUNKS};

const ALICE: u64 = 2;
const BOB: u64 = 3;
const PARAGRAPHS: usize = 3;
const NODES: [&str; 2] = ["db0", "db1"];
/// A node signs a request's blocks with the key of the identity that makes it
/// only when it holds that key, as an in-process node does. A node behind
/// HTTP or the CLI signs with its own key, so Alice's article would be
/// registered to `db0`'s node identity on `db1`, not to Alice.
const CLIENTS: &[ClientType] = &[ClientType::InProcess];

const POLICY: &str = r#"
name: Test Policy
description: A Policy
resources:
- name: users
  permissions:
  - expr: reader + updater
    name: read
  - expr: updater
    name: update
  - expr: deleter
    name: delete
  relations:
  - name: admin
    manages:
    - reader
    - updater
    types:
    - actor
  - name: deleter
    types:
    - actor
  - name: reader
    types:
    - actor
  - name: updater
    types:
    - actor
"#;

fn on(node: &str, identity: Option<u64>) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: identity,
        ..Default::default()
    }
}

fn schema(node: &str) -> Text {
    Text::concat([
        Text::from(r#"type Article @policy(id: ""#),
        Text::reference(&format!("policy_{node}")),
        Text::from(
            r#"", resource: "users") {
                title: String
                body: String @chunk(maxChars: 64)
            }"#,
        ),
    ])
}

fn grant(node: &str, relation: &str, bob: bool, peer: Option<&str>) -> Actions {
    AddDACActorRelationship {
        collection: "Article".into(),
        doc_id: Text::reference("article"),
        relation: relation.into(),
        target_identity_seed: bob.then_some(BOB),
        target_identity_node: peer.map(str::to_owned),
        expected_data: json!({ "existedAlready": false }),
        common: on(node, Some(ALICE)),
        ..Default::default()
    }
    .into()
}

/// Two nodes with the policy and the protected `Article`, connected, and
/// Alice's article on `db0`, which each node lets the other read.
fn alice_writes_on_db0(encrypted: bool) -> Vec<Actions> {
    let mut actions = Vec::new();
    for (seed, node) in NODES.iter().enumerate() {
        actions.push(
            NewNode {
                node_identity_seed: Some(seed as u64),
                network: true,
                kms: encrypted,
                with_identity: true,
                enable_signing: true,
                // A Local ACP node registers a replicated genesis's signer
                // only for a collection its host opted in, so both nodes
                // opt `Article` in: Alice owns it on `db0` and, replicated,
                // on `db1`, where the grants below and the chunk signer
                // checks need her as its owner.
                genesis_read_access: Some(Box::new(GenesisReadAccessSpec {
                    collection: "Article".into(),
                    addressed_by: None,
                })),
                common: on(node, None),
                ..Default::default()
            }
            .into(),
        );
    }
    for node in NODES {
        actions.extend([
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    capture: captures([(&format!("policy_{node}"), "/policyID")]),
                    ..on(node, Some(ALICE))
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: schema(node),
                common: on(node, None),
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                common: on(node, None),
                ..Default::default()
            }
            .into(),
        ]);
    }
    actions.extend([
        ConnectPeers {
            target: "db1".into(),
            common: on("db0", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            common: Common {
                retry: true,
                capture: captures([("article", "/docID")]),
                ..on("db0", Some(ALICE))
            },
            ..alice_article(encrypted)
        }
        .into(),
        grant("db0", "reader", false, Some("db1")),
    ]);
    actions
}

fn alice_article(encrypted: bool) -> AddDoc {
    AddDoc {
        collection: "Article".into(),
        doc_map: Some(json!({ "title": "t", "body": body(PARAGRAPHS, "plans") })),
        is_doc_encrypted: encrypted.then_some(true),
        encrypted_fields: encrypted.then(Vec::new),
        ..Default::default()
    }
}

/// Captures Alice's chunk IDs and their heads on `db0` without syncing the article.
fn capture_chunks() -> Actions {
    Request {
        request: format!(
            "query {{ {CHUNKS}(order: {{hash: ASC}}) {{ _docID _version {{ cid }} }} }}"
        )
        .into(),
        expected_data: json!({ CHUNKS: m::length(PARAGRAPHS as u64) }),
        common: Common {
            capture: (0..PARAGRAPHS)
                .flat_map(|i| {
                    [
                        (format!("alice{i}"), format!("/data/{CHUNKS}/{i}/_docID")),
                        (
                            format!("alice_head{i}"),
                            format!("/data/{CHUNKS}/{i}/_version/0/cid"),
                        ),
                    ]
                })
                .collect(),
            ..on("db0", Some(ALICE))
        },
        ..Default::default()
    }
    .into()
}

fn capture_article_head() -> Actions {
    Request {
        request: "query { Article { _version { cid } } }".into(),
        expected_data: json!({ "Article": [{ "_version": [{ "cid": m::nonempty_string() }] }] }),
        common: Common {
            capture: captures([("article_head", "/data/Article/0/_version/0/cid")]),
            ..on("db0", Some(ALICE))
        },
        ..Default::default()
    }
    .into()
}

fn alice_sees_peer_commits(text: &str) -> Actions {
    let chunks: Vec<_> = (0..PARAGRAPHS)
        .map(|i| {
            json!({
                "_docID": m::same(&format!("alice{i}")),
                "_version": [{ "cid": m::same(&format!("alice_head{i}")) }],
            })
        })
        .collect();
    eventually(
        Request {
            request: format!(
                "query {{ Article {{ _docID body _version {{ cid }} }} {CHUNKS}(order: {{hash: ASC}}) {{ _docID _version {{ cid }} }} }}"
            )
            .into(),
            expected_data: json!({
                "Article": [{
                    "_docID": m::same("article"),
                    "body": text,
                    "_version": [{ "cid": m::same("article_head") }],
                }],
                CHUNKS: chunks,
            }),
            common: on("db1", Some(ALICE)),
            ..Default::default()
        }
        .into(),
    )
}

fn alice_chunks() -> Vec<Text> {
    (0..PARAGRAPHS)
        .map(|i| Text::reference(&format!("alice{i}")))
        .collect()
}

fn alice_sees_no_article_or_chunks() -> Actions {
    Request {
        request: format!("query {{ Article {{ body }} {CHUNKS} {{ text }} }}").into(),
        expected_data: json!({ "Article": [], CHUNKS: [] }),
        common: on("db1", Some(ALICE)),
        ..Default::default()
    }
    .into()
}

fn sync(collection: &str, ids: Vec<Text>, node: &str) -> Actions {
    SyncDocs {
        collection: collection.into(),
        doc_ids: ids,
        concurrency: 1,
        common: on(node, None),
        ..Default::default()
    }
    .into()
}

/// `node` shows Alice exactly the chunks of `text`.
fn alice_sees(node: &str, text: &str) -> Actions {
    let rows: Vec<Value> = texts(text)
        .into_iter()
        .map(|text| json!({ "text": text }))
        .collect();
    let mut common = on(node, Some(ALICE));
    common.unordered = vec![format!("/data/{CHUNKS}")];
    eventually(
        Request {
            request: format!("query {{ Article {{ body }} {CHUNKS} {{ text }} }}").into(),
            expected_data: json!({ "Article": [{ "body": text }], CHUNKS: rows }),
            common,
            ..Default::default()
        }
        .into(),
    )
}

/// Bob, whom only `db1` lets update the article, rewrites it there, and the
/// chunks of his text are named `bob0` to `bob<n-1>`.
fn bob_writes_on_db1(text: &str) -> Vec<Actions> {
    let mut actions = vec![
        grant("db1", "updater", true, None),
        update_article_on("article", text, Some("db1"), BOB),
        Request {
            request: format!("query {{ {CHUNKS} {{ _docID }} }}").into(),
            expected_data: json!({ CHUNKS: m::length(PARAGRAPHS as u64) }),
            common: Common {
                capture: (0..PARAGRAPHS)
                    .map(|i| (format!("bob{i}"), format!("/data/{CHUNKS}/{i}/_docID")))
                    .collect(),
                ..on("db1", Some(BOB))
            },
            ..Default::default()
        }
        .into(),
    ];
    actions.extend((0..PARAGRAPHS).map(capture_bob_creation));
    actions
}

/// Names `bob<i>cid` the commit that created Bob's chunk `bob<i>` on `db1`.
fn capture_bob_creation(i: usize) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference(&format!("bob{i}")),
            Text::from(r#"", order: {height: ASC}, filter: {fieldName: {_eq: "_C"}}) { cid } }"#),
        ]),
        expected_data: json!({ "_commits": m::nonempty() }),
        common: Common {
            capture: captures([(format!("bob{i}cid").as_str(), "/data/_commits/0/cid")]),
            ..on("db1", Some(BOB))
        },
        ..Default::default()
    }
    .into()
}

fn update_article_on(capture: &str, text: &str, node: Option<&str>, identity: u64) -> Actions {
    let mut update = super::support::update_article_on(capture, text, node);
    if let Actions::Request(request) = &mut update {
        request.common.identity_seed = Some(identity);
        request.expected_data = json!({ "update_Article": m::length(1) });
    }
    update
}

/// `db0` holds no commit Bob made for his chunk `bob<i>`, though Alice's text
/// gives her own chunk the same ID.
fn db0_has_no_commits_of_bob(i: usize) -> Actions {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(cid: ""#),
            Text::reference(&format!("bob{i}cid")),
            Text::from(r#"") { cid } }"#),
        ]),
        expected_data: json!({ "_commits": [] }),
        common: on("db0", Some(ALICE)),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected")]
fn a_peer_chunk_merges_only_from_a_signer_who_may_update_the_parent() {
    peer_chunk_requires_parent_update_permission(false);
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected")]
fn an_encrypted_peer_chunk_merges_only_from_a_signer_who_may_update_the_parent() {
    peer_chunk_requires_parent_update_permission(true);
}

fn peer_chunk_requires_parent_update_permission(encrypted: bool) {
    let alice = body(PARAGRAPHS, "plans");
    let bob = body(PARAGRAPHS, "lies");
    let mut actions = alice_writes_on_db0(encrypted);
    actions.extend([
        sync("Article", vec![Text::reference("article")], "db1"),
        alice_sees("db1", &alice),
        grant("db1", "reader", false, Some("db0")),
    ]);
    actions.extend(bob_writes_on_db1(&bob));
    actions.extend([
        sync("Article", vec![Text::reference("article")], "db0"),
        sync(
            CHUNKS,
            (0..PARAGRAPHS)
                .map(|i| Text::reference(&format!("bob{i}")))
                .collect(),
            "db0",
        ),
        alice_sees("db0", &alice),
        // Alice writes Bob's text herself: her node makes its own chunks, so
        // nothing of Bob's is stored to be shown or kept.
        update_article_on("article", &bob, Some("db0"), ALICE),
        alice_sees("db0", &bob),
    ]);
    actions.extend((0..PARAGRAPHS).map(db0_has_no_commits_of_bob));
    let mut case = without_default_node(actions);
    case.client_types = Some(CLIENTS);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected")]
fn a_chunk_waits_for_its_parent_to_commit() {
    let alice = body(PARAGRAPHS, "plans");
    let mut actions = alice_writes_on_db0(false);
    actions.extend([
        capture_article_head(),
        capture_chunks(),
        sync(CHUNKS, alice_chunks(), "db1"),
        WaitForBlocks {
            cids: (0..PARAGRAPHS)
                .map(|i| Text::reference(&format!("alice_head{i}")))
                .collect(),
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        alice_sees_no_article_or_chunks(),
        // Open and discard as the in-process transaction owner. Alice still
        // signs the write, which stages the same parent without publishing it.
        TxnBegin {
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        AddDoc {
            txn: Some(0),
            expected_data: json!({ "docID": m::same("article") }),
            common: on("db1", Some(ALICE)),
            ..alice_article(false)
        }
        .into(),
        alice_sees_no_article_or_chunks(),
        TxnDiscard {
            txn: 0,
            common: on("db1", None),
            ..Default::default()
        }
        .into(),
        alice_sees_no_article_or_chunks(),
        // Fetch the peer parent and check the actual peer commits, not just
        // equivalent text. Parent sync can also carry the chunks, so this
        // does not isolate the merge batch's after-commit retry path.
        sync("Article", vec![Text::reference("article")], "db1"),
        alice_sees_peer_commits(&alice),
    ]);
    let mut case = without_default_node(actions);
    case.client_types = Some(CLIENTS);
    case.execute();
}

#[test]
#[mantra_macros::req_test("defra.chunk.replicate.protected")]
fn an_encrypted_protected_chunk_merges_after_its_parent() {
    let alice = body(PARAGRAPHS, "plans");
    let mut actions = alice_writes_on_db0(true);
    actions.extend([
        capture_chunks(),
        sync("Article", vec![Text::reference("article")], "db1"),
        sync(CHUNKS, alice_chunks(), "db1"),
        alice_sees("db1", &alice),
    ]);
    let mut case = without_default_node(actions);
    case.client_types = Some(CLIENTS);
    case.execute();
}
