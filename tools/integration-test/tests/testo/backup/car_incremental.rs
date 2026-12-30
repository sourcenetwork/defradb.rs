//! Incremental block backups (`defra.backup.car.incremental`): what one holds,
//! restoring a chain, verifying it, and compacting it.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, CompactBackup,
    CompareBackups, DeleteDACActorRelationship, ExportBackup, ImportBackup, NewNode, PruneHistory,
    PurgeDocs, Request, UpdateDoc, VerifyBackup,
};
use integration_test::m;
use integration_test::scenario::{captures, identity, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const LIBRARY: &str = "type User { name: String age: Int } type Book { title: String }";

/// A collection and its `@chunk` collection, as the db tests write them.
const ARTICLES: &str = r#"type Article { title: String body: String @chunk(maxChars: 64) }"#;

/// Where an action runs: the node `node`, as no identity.
fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn collection(node: &str, sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn add(node: &str, collection: &str, doc: Value, capture: &str) -> Actions {
    let mut common = on(node);
    common.capture = captures([(capture, "/docID")]);
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        common,
        ..Default::default()
    }
    .into()
}

fn update(node: &str, collection: &str, doc_id: &str, doc: Value) -> Actions {
    UpdateDoc {
        collection: collection.into(),
        doc_id: Text::reference(doc_id),
        doc_map: doc,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// A full backup of `node` written under `file`.
fn export(node: &str, file: &str) -> ExportBackup {
    ExportBackup {
        file: file.into(),
        common: on(node),
        ..Default::default()
    }
}

/// An incremental backup of `node` written under `file`, taken against the
/// chain `parents`.
fn incremental(node: &str, file: &str, parents: &[&str]) -> Actions {
    ExportBackup {
        file: file.into(),
        parents: parents.iter().map(|name| (*name).into()).collect(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn query(node: &str, request: &str, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Where an action runs: the node `node`, as identity `seed`.
fn as_seed(node: &str, seed: u64) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// `db0` with two users and a book, each document's ID captured.
fn a_library() -> Vec<Actions> {
    vec![
        node("db0"),
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada", "age": 36 }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        add("db0", "Book", json!({ "title": "Notes" }), "notes"),
    ]
}

fn run(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(RUST),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Runs the in-process client only: the case drives a test-only export option
/// the node binary does not carry (`ExportOptions::force_unordered`).
fn run_in_process(actions: Vec<Actions>) {
    TestCase {
        client_types: Some(&[ClientType::InProcess]),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_holds_exactly_the_blocks_its_parent_lacks() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc.car", &["full.car"]),
        export("db0", "later.car").into(),
        // The chain's two files hold between them exactly what the later full
        // backup holds: the incremental holds the update's new blocks and none
        // the full backup holds, unchanged documents' blocks and entries
        // included, so the chain's bodies are the later full backup's.
        CompareBackups {
            files: vec!["full.car".into(), "inc.car".into()],
            against: "later.car".into(),
            expected_data: json!({
                "blocks": [m::positive(), m::positive()],
                "overlap": 0,
                "missingFromChain": [],
                "chainOnly": [],
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn restoring_a_chain_equals_a_full_backup() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc.car", &["full.car"]),
        export("db0", "later.car").into(),
        node("chain"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("chain"),
            ..Default::default()
        }
        .into(),
        node("whole"),
        ImportBackup {
            file: "later.car".into(),
            expected_data: json!({}),
            common: on("whole"),
            ..Default::default()
        }
        .into(),
        // What the chain restores is what the full backup restores, document
        // for document.
        query(
            "chain",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ])) }),
        ),
        query(
            "whole",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ])) }),
        ),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.verify.chain")]
fn a_chain_with_a_gap_is_refused() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc.car", &["full.car"]),
        update("db0", "User", "ada", json!({ "age": 38 })),
        incremental("db0", "inc2.car", &["full.car", "inc.car"]),
        // The second incremental names the first, which the files given do not
        // hold: a gap.
        VerifyBackup {
            files: vec!["full.car".into(), "inc2.car".into()],
            chain: true,
            expected_error: Some("not the files before it".into()),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.parent")]
fn an_incremental_needs_its_parent_imported_first() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc.car", &["full.car"]),
        node("target"),
        // The incremental alone: its parent was never imported here.
        ImportBackup {
            file: "inc.car".into(),
            expected_error: Some("imported first".into()),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        // The refusal wrote nothing: the fresh target has no User type yet.
        Request {
            request: r#"query { __type(name: "User") { name } }"#.into(),
            expected_data: json!({ "__type": null }),
            common: on("target"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compacted_chain_holds_what_the_chain_holds() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc.car", &["full.car"]),
        export("db0", "later.car").into(),
        CompactBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            file: "compacted.car".into(),
            expected_data: m::object(json!({
                "kind": "full",
                "collections": "all",
            })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // The compacted file holds every block the chain's files hold, each
        // once, and nothing the later full backup lacks.
        CompareBackups {
            files: vec!["compacted.car".into()],
            against: "later.car".into(),
            expected_data: json!({
                "blocks": [m::positive()],
                "overlap": 0,
                "missingFromChain": [],
                "chainOnly": [],
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("restored"),
        ImportBackup {
            file: "compacted.car".into(),
            expected_data: json!({}),
            common: on("restored"),
            ..Default::default()
        }
        .into(),
        query(
            "restored",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ])) }),
        ),
    ]);
    run(actions);
}

/// A compact writes the signature and encryption metadata leaves a document
/// span holds without decoding them as CRDT blocks, and the compacted file
/// imports (`defra.backup.car.compact`).
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compacted_chain_with_signing_and_keys_imports() {
    run(vec![
        NewNode {
            enable_signing: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        collection("db0", "type User { name: String }"),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            is_doc_encrypted: Some(true),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "full.car".into(),
            include_keys: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        CompactBackup {
            files: vec!["full.car".into()],
            file: "compacted.car".into(),
            include_keys: true,
            expected_data: m::object(json!({
                "kind": "full",
                "collections": "all",
            })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("restored"),
        ImportBackup {
            file: "compacted.car".into(),
            expected_data: json!({}),
            common: on("restored"),
            ..Default::default()
        }
        .into(),
        query(
            "restored",
            "query { User { name } }",
            json!({ "User": [{ "name": "Ada" }] }),
        ),
    ]);
}

/// A chain over a collection with a local document ACP policy: the full backup
/// holds one document, the incremental no change at all, and the import of the
/// pair restores the document with its owner and relationship. An incremental
/// writes the complete relationship set again and no entry for the document it
/// did not change, so the import must accept a relationship marked created by
/// an earlier file of the chain (`defra.backup.car.import.access_control`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_chain_over_a_private_document_imports_with_its_relationships() {
    use integration_test::m;
    let policy = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    let mut with_policy = as_seed("db0", 1);
    with_policy.capture = captures([("policy", "/policyID")]);
    let mut owner = as_seed("db0", 1);
    owner.capture = captures([("shahzad", "/docID")]);
    let actions = vec![
        node("db0"),
        AddDACPolicy {
            policy: policy.into(),
            common: with_policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: owner,
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        export("db0", "full.car").into(),
        // No change: the incremental names no document and writes none of its
        // blocks, the relationship records aside.
        incremental("db0", "inc.car", &["full.car"]),
        node("db1"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The owner reads it on the node the chain was imported into, as on the
        // one that exported it.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": m::unordered(json!([{ "name": "Shahzad" }])) }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}

/// A document purged after the full backup and added again under the same
/// DocID is not the backup's creation: an unchanged incremental holds a grant
/// on that DocID in its relationship set, and restoring it skips and reports
/// that grant rather than giving the new document an old one. The owner
/// relationship, which the recreated document holds as it stands, is
/// accepted, and the import does not revoke it: no created mark of this
/// caller's names the recreated document any more
/// (`defra.backup.car.import.access_control`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn an_unchanged_incremental_does_not_restore_a_grant_on_a_recreated_document() {
    let policy = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    let mut with_policy = as_seed("db0", 1);
    with_policy.capture = captures([("policy", "/policyID")]);
    let mut owner = as_seed("db0", 1);
    owner.capture = captures([("shahzad", "/docID")]);
    let mut recreated = as_seed("db1", 1);
    recreated.capture = captures([("shahzad2", "/docID")]);
    let actions = vec![
        node("db0"),
        AddDACPolicy {
            policy: policy.into(),
            common: with_policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: owner,
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        export("db0", "full.car").into(),
        // No change: the incremental names no document and writes none of its
        // blocks, the relationship records aside.
        incremental("db0", "inc.car", &["full.car"]),
        node("db1"),
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("shahzad")],
            expected_count: Some(1),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // Added again under the same owner and content: same genesis and
        // DocID, with no grant to seed 2.
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            expected_data: json!({ "docID": m::r("shahzad") }),
            common: recreated,
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "inc.car".into(),
            expected_data: json!({
                "skipped": 1,
                "skippedRelationships": [{
                    "policy": m::r("policy"),
                    "resource": "users",
                    "object": m::r("shahzad"),
                    "relation": "reader",
                    "subject": identity::did(2),
                }],
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The incremental changed no grant: seed 2 reads nothing and sees no
        // commits of the recreated document.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        Request {
            request: Text::concat([
                Text::from(r#"query { _commits(docID: ""#),
                Text::reference("shahzad"),
                Text::from(r#"") { cid } }"#),
            ]),
            expected_data: json!({ "_commits": [] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        // The owner still reads it and its commits.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": m::unordered(json!([{ "name": "Shahzad" }])) }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}

/// A grant the node makes on a document it purged and added again is its
/// own, though the chain's full backup added and recorded the same grant
/// before the purge: an incremental that no longer holds it, revoked on the
/// source since, leaves it, since no created mark of this caller's names the
/// recreated document any more (`defra.backup.car.format.state`).
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_incremental_leaves_a_grant_the_node_made_on_a_recreated_document() {
    let policy = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    let mut with_policy = as_seed("db0", 1);
    with_policy.capture = captures([("policy", "/policyID")]);
    let mut owner = as_seed("db0", 1);
    owner.capture = captures([("shahzad", "/docID")]);
    let grant = |node: &str| -> Actions {
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed(node, 1),
            ..Default::default()
        }
        .into()
    };
    let actions = vec![
        node("db0"),
        AddDACPolicy {
            policy: policy.into(),
            common: with_policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: owner,
            ..Default::default()
        }
        .into(),
        grant("db0"),
        export("db0", "full.car").into(),
        // The source revokes the grant: the incremental holds the owner alone.
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        node("db1"),
        // The full backup adds and records the owner and the grant.
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("shahzad")],
            expected_count: Some(1),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // Added again under the same owner and content, and the node grants
        // seed 2 itself.
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            expected_data: json!({ "docID": m::r("shahzad") }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        grant("db1"),
        // The owner is accepted as the node holds it; nothing is skipped.
        ImportBackup {
            file: "inc.car".into(),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The node's own grant and owner stand: seed 2 reads it, and the
        // document is still registered, so an identity with no relationship
        // reads nothing (a document with no owner left would be public).
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}

/// A chunked document purged after the full backup: the incremental carries a
/// headless entry for the article and its chunk documents. Restore is add-only
/// and skips those entries, so the base's article and its chunks stay
/// (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_chain_restore_keeps_a_purged_chunked_document() {
    let mut with_body = on("db0");
    with_body.capture = captures([("article", "/docID")]);
    let long =
        "Paragraph one is long enough to be a chunk of its own. Paragraph two is long enough too.";
    let actions = vec![
        node("db0"),
        collection("db0", ARTICLES),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "first", "body": long })),
            common: with_body,
            ..Default::default()
        }
        .into(),
        export("db0", "full.car").into(),
        PurgeDocs {
            collection: "Article".into(),
            doc_ids: vec![Text::reference("article")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        node("db1"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        query(
            "db1",
            "query { Article { title body } }",
            json!({ "Article": [{ "title": "first", "body": long }] }),
        ),
        query(
            "db1",
            "query { Article__body_chunk { text } }",
            json!({ "Article__body_chunk": m::nonempty() }),
        ),
    ];
    run(actions);
}

/// A chunked document whose body is deleted: `compact` files the delete under
/// the chunk document it deletes, after every document, and the compacted file
/// imports. A compaction that keyed the delete by the last document written
/// would file it under another document, or emit it before the blocks it links
/// (`defra.backup.car.compact`, `defra.backup.car.format.order`).
#[test]
#[mantra_macros::req_test("defra.backup.car.compact")]
fn a_compacted_chain_over_a_chunked_document_imports() {
    let mut with_body = on("db0");
    with_body.capture = captures([("article", "/docID")]);
    let long =
        "Paragraph one is long enough to be a chunk of its own. Paragraph two is long enough too.";
    let actions = vec![
        node("db0"),
        collection("db0", ARTICLES),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "first", "body": long })),
            common: with_body,
            ..Default::default()
        }
        .into(),
        export("db0", "full.car").into(),
        UpdateDoc {
            collection: "Article".into(),
            doc_id: Text::reference("article"),
            doc_map: json!({ "body": "short" }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        CompactBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            file: "compacted.car".into(),
            expected_data: m::object(json!({ "kind": "full" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("restored"),
        ImportBackup {
            file: "compacted.car".into(),
            expected_data: json!({}),
            common: on("restored"),
            ..Default::default()
        }
        .into(),
        query(
            "restored",
            "query { Article { title body } }",
            json!({ "Article": m::unordered(json!([
                { "title": "first", "body": "short" },
            ])) }),
        ),
    ];
    run(actions);
}

/// An incremental over a history written links-first (`Shape::Unordered`) holds
/// no block the chain holds: a document whose update carries an unchanged field
/// links a block from before the chain, and its history is walked whole and
/// written links-first rather than by key. The Unordered pass filters by the
/// carried set as the key-ordered pass does, so the file is exact
/// (`defra.backup.car.incremental.contents`). Forcing the shape is a
/// test-only knob (`ExportOptions::force_unordered`): a node's own writes
/// never break the key order, but the pass must still be exact when one does.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_over_an_unordered_history_resends_no_chain_block() {
    let mut forced = export("db0", "full.car");
    forced.force_unordered = true;
    let actions = vec![
        node("db0"),
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada", "age": 36 }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        forced.into(),
        update("db0", "User", "ada", json!({ "age": 37 })),
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            force_unordered: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        CompareBackups {
            files: vec!["full.car".into(), "inc.car".into()],
            against: "full.car".into(),
            expected_data: json!({
                "blocks": [m::positive(), m::positive()],
                // No block the full backup holds is written again: the
                // Unordered pass left out every block the chain, its carried
                // set, says it holds.
                "overlap": 0,
                // The incremental adds the update's new blocks and no other:
                // it holds the full backup's blocks and then some.
                "missingFromChain": [],
                "chainOnly": m::nonempty(),
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];
    run_in_process(actions);
}

/// A chain whose files each change a different document: the second file
/// changes one, the third another, the fourth a third. Taking an incremental
/// over all three writes only the fourth document's blocks, and the chain
/// restores and compacts to every document's latest state.
///
/// The merge holds one entry a file, the smallest DocID first, and a later
/// file's entry for a document wins over an earlier one's. A later file's entry
/// for *another* document must stay held for its own turn. With three files
/// naming three different documents, two of those entries are always for
/// documents other than the smallest, so a merge that drops them is exercised
/// on the first step whatever order the DocIDs hash to. Dropped, the document
/// reads at its state before the chain, and the file resends blocks the chain
/// holds (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_over_a_chain_of_different_documents_resends_nothing() {
    let actions = vec![
        node("db0"),
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada", "age": 36 }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        add("db0", "User", json!({ "name": "Linus" }), "linus"),
        export("db0", "full.car").into(),
        // One document a file, each file naming a document the one before it
        // did not.
        update("db0", "User", "ada", json!({ "age": 37 })),
        incremental("db0", "inc1.car", &["full.car"]),
        update("db0", "User", "grace", json!({ "age": 41 })),
        incremental("db0", "inc2.car", &["full.car", "inc1.car"]),
        update("db0", "User", "linus", json!({ "age": 55 })),
        incremental("db0", "inc3.car", &["full.car", "inc1.car", "inc2.car"]),
        export("db0", "later.car").into(),
        CompareBackups {
            files: vec![
                "full.car".into(),
                "inc1.car".into(),
                "inc2.car".into(),
                "inc3.car".into(),
            ],
            against: "later.car".into(),
            expected_data: json!({
                "blocks": [
                    m::positive(),
                    m::positive(),
                    m::positive(),
                    m::positive(),
                ],
                // Each file holds its own document's new blocks and none an
                // earlier file holds.
                "overlap": 0,
                "missingFromChain": [],
                "chainOnly": [],
            }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // The whole chain restores to every document's latest state.
        node("chain"),
        ImportBackup {
            files: vec![
                "full.car".into(),
                "inc1.car".into(),
                "inc2.car".into(),
                "inc3.car".into(),
            ],
            expected_data: json!({}),
            common: on("chain"),
            ..Default::default()
        }
        .into(),
        query(
            "chain",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": 41 },
                { "_docID": m::r("linus"), "name": "Linus", "age": 55 },
            ])) }),
        ),
        // And so does its compaction.
        CompactBackup {
            files: vec![
                "full.car".into(),
                "inc1.car".into(),
                "inc2.car".into(),
                "inc3.car".into(),
            ],
            file: "compacted.car".into(),
            expected_data: m::object(json!({ "kind": "full", "collections": "all" })),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("compacted"),
        ImportBackup {
            file: "compacted.car".into(),
            expected_data: json!({}),
            common: on("compacted"),
            ..Default::default()
        }
        .into(),
        query(
            "compacted",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": 41 },
                { "_docID": m::r("linus"), "name": "Linus", "age": 55 },
            ])) }),
        ),
    ];
    run(actions);
}

/// A changed document's new encryption key is written, not dropped. The
/// incremental's walk finds the update's composites naming a key the chain does
/// not hold, and a diff that carries the blocks alone leaves the key out: the
/// file then names a key neither it nor the chain holds, which an import
/// refuses (`defra.backup.car.incremental.contents`,
/// `defra.backup.car.export.keys`).
///
/// The update encrypts a field the chain never held encrypted: a key is derived
/// from its field and document, so only a field not encrypted before has one the
/// chain lacks.
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn an_incremental_carries_a_new_field_key() {
    let mut created = on("db0");
    created.capture = captures([("ada", "/data/add_User/0/_docID")]);
    let actions = vec![
        node("db0"),
        collection("db0", "type User { name: String secret: String note: String }"),
        Request {
            request: r#"mutation { add_User(input: {name: "Ada", secret: "first", note: "one"}, encryptFields: [secret]) { _docID } }"#.into(),
            expected_data: json!({ "add_User": m::unordered(json!([{ "_docID": m::nonempty_string() }])) }),
            common: created,
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "full.car".into(),
            include_keys: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // The update encrypts `note`, which the full backup holds in the clear:
        // its key is one neither file before the incremental holds.
        Request {
            request: Text::concat([
                Text::from(r#"mutation { update_User(docID: ""#),
                Text::reference("ada"),
                Text::from(
                    r#"", input: {note: "two"}, encryptFields: [note]) { _docID } }"#,
                ),
            ]),
            expected_data: json!({ "update_User": m::unordered(json!([{ "_docID": m::r("ada") }])) }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            include_keys: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // Every block either file names is in it or in the chain: the new key
        // is named by the incremental's update composites and written by it.
        VerifyBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            chain: true,
            expected_data: json!({ "verified": 2 }),
            ..Default::default()
        }
        .into(),
        // And the chain restores the document, its fields decrypted.
        node("restored"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("restored"),
            ..Default::default()
        }
        .into(),
        query(
            "restored",
            "query { User { name secret note } }",
            json!({ "User": m::unordered(json!([
                { "name": "Ada", "secret": "first", "note": "two" },
            ])) }),
        ),
    ];
    run(actions);
}

/// An incremental over a document whose older commits this node pruned is
/// refused as pruned history, naming the document, not as a block the store
/// lacks. The chain's last entry names a head the node no longer holds, which
/// the diff reads before it walks the change: a diff that reported the missing
/// block would name a CID and no document
/// (`defra.backup.car.export.pruned`).
#[test]
#[mantra_macros::req_test("defra.backup.car.export.pruned")]
fn an_incremental_over_a_pruned_history_names_the_document() {
    let mut created = on("db0");
    created.capture = captures([("john", "/docID")]);
    let update = |age: i64| -> Actions {
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("john"),
            doc_map: json!({ "age": age }),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    let actions = vec![
        node("db0"),
        collection(
            "db0",
            "type User @retention(maxDepth: 2) { name: String age: Int }",
        ),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "John", "age": 21 })),
            common: created,
            ..Default::default()
        }
        .into(),
        export("db0", "full.car").into(),
        update(22),
        update(23),
        update(24),
        // The chain's head's ancestors go; the document changed after the
        // full backup, so the incremental would write it.
        PruneHistory {
            collection: "User".into(),
            expected_count: Some(2),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            expected_error: Some("cannot back up documents whose history was pruned: ".into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}

/// A document purged by the source after the full backup is named by the
/// incremental with an entry naming no heads. Restore is add-only: the
/// headless entry deletes nothing, so the chain keeps the document the base
/// restored, alongside the unchanged Grace (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_chain_restore_keeps_a_document_purged_since_the_base() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("ada")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        node("chain"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("chain"),
            ..Default::default()
        }
        .into(),
        // Add-only restore: the headless entry for Ada deletes nothing, so
        // the chain restores both Ada and Grace.
        query(
            "chain",
            "query { User { name } }",
            json!({ "User": m::unordered(json!([
                { "name": "Ada" },
                { "name": "Grace" },
            ])) }),
        ),
    ]);
    run(actions);
}

/// A target that updated a document the base restored keeps its local update
/// when an incremental naming that document with no heads is imported:
/// restore is add-only and never deletes (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_headless_entry_keeps_the_targets_local_update() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("ada")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        node("target"),
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        update("target", "User", "ada", json!({ "age": 37 })),
        ImportBackup {
            file: "inc.car".into(),
            expected_data: json!({}),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        query(
            "target",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ])) }),
        ),
    ]);
    run(actions);
}

/// A document the target no longer holds stays absent when an incremental
/// naming it with no heads is imported: add-only restore neither deletes nor
/// resurrects (`defra.backup.car.incremental.contents`).
#[test]
#[mantra_macros::req_test("defra.backup.car.incremental")]
#[mantra_macros::req_test("defra.backup.car.incremental.contents")]
fn a_headless_entry_leaves_an_absent_document_absent() {
    let mut actions = a_library();
    actions.extend([
        export("db0", "full.car").into(),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("ada")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        incremental("db0", "inc.car", &["full.car"]),
        node("target"),
        ImportBackup {
            file: "full.car".into(),
            expected_data: json!({}),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("ada")],
            expected_count: Some(1),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            file: "inc.car".into(),
            expected_data: json!({}),
            common: on("target"),
            ..Default::default()
        }
        .into(),
        query(
            "target",
            "query { User { _docID name age } }",
            json!({ "User": m::unordered(json!([
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ])) }),
        ),
    ]);
    run(actions);
}

/// A relationship revoked between two files is gone from a chain restore: an
/// incremental holds the complete relationship set, and one the chain held and
/// it lacks is revoked (`defra.backup.car.format.state`).
#[test]
#[mantra_macros::req_test("defra.backup.car.format.state")]
fn a_chain_restore_revokes_a_relationship_a_later_file_drops() {
    let policy = r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;
    let mut with_policy = as_seed("db0", 1);
    with_policy.capture = captures([("policy", "/policyID")]);
    let mut owner = as_seed("db0", 1);
    owner.capture = captures([("shahzad", "/docID")]);
    let actions = vec![
        node("db0"),
        AddDACPolicy {
            policy: policy.into(),
            common: with_policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: owner,
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        // The full backup holds the grant.
        export("db0", "full.car").into(),
        DeleteDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("shahzad"),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        // The incremental holds the set without it.
        incremental("db0", "inc.car", &["full.car"]),
        node("db1"),
        ImportBackup {
            files: vec!["full.car".into(), "inc.car".into()],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The revoked identity reads nothing on the imported node: the query is
        // filtered, as it is on the one that revoked it.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        // The owner still can.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": m::unordered(json!([{ "name": "Shahzad" }])) }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}
