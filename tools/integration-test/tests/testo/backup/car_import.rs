//! Importing a block backup (`defra.backup.car.import`): a backup exported
//! from one node imported into another, into a node that has data, again,
//! damaged, by whom, and over a capped HTTP server.

use integration_test::actions::shared::RefuseReplication;
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddView, DamageBackup,
    DeleteDoc, ExportBackup, GetCollections, ImportBackup, NewNode, PurgeDocs, Request, UpdateDoc,
    WaitForBlocks,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const LIBRARY: &str = "type User { name: String age: Int } type Book { title: String }";

/// Where an action runs: the node `node`, as no identity.
fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

/// Where an action runs: the node `node`, as identity `seed`.
fn as_seed(node: &str, seed: u64) -> Common {
    Common {
        node: Some(node.into()),
        identity_seed: Some(seed),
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

fn export(node: &str, file: &str) -> Actions {
    ExportBackup {
        file: file.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn import(node: &str, file: &str) -> Actions {
    ImportBackup {
        file: file.into(),
        expected_data: json!({}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn refused(node: &str, file: &str, error: &str) -> Actions {
    ImportBackup {
        file: file.into(),
        expected_error: Some(error.into()),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// An import into `node` of the default backup that fails with exactly
/// `error`.
fn refused_whole(node: &str, error: impl Into<Text>) -> Actions {
    ImportBackup {
        expected_error: Some(error.into()),
        whole_error: true,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn query(node: &str, request: impl Into<Text>, expected_data: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `db0` with two users, one of them updated, one deleted, and a book,
/// exported to the default backup; `ada` names Ada's document and
/// `ada_head` and `ada_genesis` the two commits of its version list.
fn a_library_on_db0() -> Vec<Actions> {
    a_library_on(node("db0"))
}

/// [`a_library_on_db0`] on a `db0` that signs its blocks.
fn a_signed_library_on_db0() -> Vec<Actions> {
    a_library_on(
        NewNode {
            enable_signing: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    )
}

fn a_library_on(db0: Actions) -> Vec<Actions> {
    let mut head = on("db0");
    head.capture = captures([
        ("ada_head", "/data/User/0/_version/0/cid"),
        ("ada_genesis", "/data/User/0/_version/1/cid"),
    ]);
    vec![
        db0,
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada", "age": 36 }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        add("db0", "User", json!({ "name": "Linus" }), "linus"),
        add("db0", "Book", json!({ "title": "Notes" }), "notes"),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("ada"),
            doc_map: json!({ "age": 37 }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        DeleteDoc {
            collection: "User".into(),
            doc_id: Text::reference("linus"),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { User(filter: {name: {_eq: "Ada"}}) { _version { cid } } }"#.into(),
            expected_data: json!({ "User": [{ "_version": [{ "cid": m::cid() }, { "cid": m::cid() }] }] }),
            common: head,
            ..Default::default()
        }
        .into(),
        export("db0", ""),
    ]
}

/// What `db0`'s library reads as, with each document's ID.
fn the_library(node: &str) -> [Actions; 3] {
    let mut users = on(node);
    users.unordered = vec!["/data/User".into()];
    [
        Request {
            request: "query { User { _docID name age } }".into(),
            expected_data: json!({ "User": [
                { "_docID": m::r("ada"), "name": "Ada", "age": 37 },
                { "_docID": m::r("grace"), "name": "Grace", "age": null },
            ] }),
            common: users,
            ..Default::default()
        }
        .into(),
        query(
            node,
            "query { Book { _docID title } }",
            json!({ "Book": [{ "_docID": m::r("notes"), "title": "Notes" }] }),
        ),
        // Ada's version list is the commits it had on db0, and the deleted
        // user stays deleted.
        query(
            node,
            r#"query { User(filter: {name: {_eq: "Ada"}}) { _version { cid } } }"#,
            json!({ "User": [{ "_version": [
                { "cid": m::r("ada_head") },
                { "cid": m::r("ada_genesis") },
            ] }] }),
        ),
    ]
}

fn run(actions: Vec<Actions>) {
    run_on(RUST, actions);
}

fn run_on(clients: &'static [ClientType], actions: Vec<Actions>) {
    TestCase {
        client_types: Some(clients),
        without_db: true,
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// Imported into an empty node, a backup gives back the collections and
/// every document under the ID, values and head commit it had.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn an_import_into_an_empty_node_gives_back_the_same_documents() {
    let mut actions = a_library_on_db0();
    actions.extend([node("db1"), import("db1", "")]);
    actions.extend(the_library("db1"));
    run(actions);
}

/// Imported into a node that has its own documents in the same collection,
/// a backup adds its documents and leaves the node's; importing it again
/// changes nothing.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn an_import_into_a_node_with_data_adds_and_a_second_changes_nothing() {
    let mut actions = a_library_on_db0();
    actions.extend([
        node("db1"),
        collection("db1", LIBRARY),
        add("db1", "User", json!({ "name": "Zed" }), "zed"),
        import("db1", ""),
        import("db1", ""),
    ]);
    actions.extend(the_library("db1").into_iter().skip(1));
    let mut users = on("db1");
    users.unordered = vec!["/data/User".into()];
    actions.push(
        Request {
            request: "query { User { _docID name } }".into(),
            expected_data: json!({ "User": [
                { "_docID": m::r("ada"), "name": "Ada" },
                { "_docID": m::r("grace"), "name": "Grace" },
                { "_docID": m::r("zed"), "name": "Zed" },
            ] }),
            common: users,
            ..Default::default()
        }
        .into(),
    );
    run(actions);
}

/// A collection of the same name with another definition is refused before
/// any document is written.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_collection_with_another_id() {
    let mut actions = a_library_on_db0();
    actions.extend([
        node("db1"),
        collection("db1", "type User { name: String }"),
        refused(
            "db1",
            "",
            "collection User exists with a different collection ID",
        ),
        query("db1", "query { User { name } }", json!({ "User": [] })),
    ]);
    run(actions);
}

/// A cut-off backup fails without its trailer; importing the whole file
/// afterwards finishes the import.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn a_cut_off_import_fails_and_the_whole_file_finishes_it() {
    let mut actions = a_library_on_db0();
    actions.extend([
        export("db0", "whole.car"),
        DamageBackup {
            keep: Some(6),
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused("db1", "", "backup is truncated: no trailer"),
        import("db1", "whole.car"),
    ]);
    actions.extend(the_library("db1"));
    run(actions);
}

/// A backup with a damaged frame fails with the frame named, and writes no
/// document of that frame.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_damaged_frame() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            flip_middle: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused("db1", "", "is corrupt"),
    ]);
    run(actions);
}

/// A JSON backup, as an older version or Go writes, is not a block backup.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.not_a_backup")]
fn an_import_refuses_a_json_backup() {
    run(vec![
        node("db1"),
        collection("db1", LIBRARY),
        ImportBackup {
            import_content: r#"{"User":[{"name":"John"}]}"#.into(),
            expected_error: Some("the file is not a DefraDB backup".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        query("db1", "query { User { name } }", json!({ "User": [] })),
    ]);
}

/// Pushed a few bytes at a time, so that blocks, records and frames arrive
/// split across pushes, the import still lands every document in file
/// order: a block's parents always come before it, whatever the pieces.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
#[mantra_macros::req_test("defra.backup.car.format.order")]
fn an_import_pushed_in_small_pieces_lands_every_document() {
    let mut actions = a_library_on_db0();
    for age in 38..44 {
        actions.push(
            UpdateDoc {
                collection: "User".into(),
                doc_id: Text::reference("grace"),
                doc_map: json!({ "age": age }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        export("db0", "deep.car"),
        node("db1"),
        ImportBackup {
            file: "deep.car".into(),
            piece: Some(7),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        query(
            "db1",
            r#"query { User(filter: {name: {_eq: "Grace"}}) { age } }"#,
            json!({ "User": [{ "age": 43 }] }),
        ),
    ]);
    actions.extend(the_library("db1").into_iter().skip(1));
    run_on(&[ClientType::InProcess], actions);
}

const POLICY: &str = r#"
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

/// `db0`, on local document ACP, with a policy, a private document of
/// identity 1 and a reader relationship for identity 2, exported to the
/// default backup.
fn a_private_document_on_db0() -> Vec<Actions> {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut shahzad = as_seed("db0", 1);
    shahzad.capture = captures([("shahzad", "/docID")]);
    vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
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
            common: shahzad,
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
        export("db0", ""),
    ]
}

/// A document under document ACP comes back with its owner and the
/// relationship granted on it: the owner and the reader read it on the
/// importing node, and nobody else does.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_restores_owners_and_relationships() {
    let users = |node: &str, seed: u64, expected: Value| -> Actions {
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": expected }),
            common: as_seed(node, seed),
            ..Default::default()
        }
        .into()
    };
    let mut actions = a_private_document_on_db0();
    actions.extend([
        node("db1"),
        import("db1", ""),
        users("db1", 1, json!([{ "name": "Shahzad" }])),
        users("db1", 2, json!([{ "name": "Shahzad" }])),
        users("db1", 3, json!([])),
    ]);
    run(actions);
}

/// A node on remote document ACP (a shared Vera node) cannot hold the
/// backup's policy and relationship, so it refuses the backup before it
/// writes anything, rather than restore the document without them.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_node_on_remote_document_acp_refuses_a_backup_with_policies() {
    let mut actions = a_private_document_on_db0();
    actions.extend([
        NewNode {
            is_document_acp_test: true,
            common: on("vera"),
            ..Default::default()
        }
        .into(),
        NewNode {
            node_identity_seed: Some(0),
            with_identity: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refused(
            "db1",
            "",
            "backup holds document access control policies and relationships, which a node on \
             remote document ACP cannot restore: import it into a node with local document ACP, \
             or export it again without the collections that have a policy",
        ),
        query(
            "db1",
            r#"query { __type(name: "Users") { name } }"#,
            json!({ "__type": null }),
        ),
    ]);
    run(actions);
}

/// An encrypted document exported with its key reads back decrypted on the
/// importing node, with no peer to ask for the key.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.encrypted")]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn an_import_reads_an_encrypted_document_back_with_its_key() {
    run(vec![
        node("db0"),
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
            include_keys: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", ""),
        query(
            "db1",
            "query { User { name } }",
            json!({ "User": [{ "name": "Ada" }] }),
        ),
    ]);
}

/// A file written again with each document's key moved past the next
/// document's record, so the first document's blocks come before its key:
/// the import stops on that document rather than restore it without its
/// encrypted field, and no document reads back.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.missing_key")]
fn an_import_whose_key_comes_after_its_document_is_refused() {
    let encrypted = |name: &str| -> Actions {
        let mut common = on("db0");
        common.capture = captures([(name, "/docID")]);
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": name })),
            is_doc_encrypted: Some(true),
            common,
            ..Default::default()
        }
        .into()
    };
    run(vec![
        node("db0"),
        collection("db0", "type User { name: String }"),
        encrypted("Ada"),
        encrypted("Grace"),
        ExportBackup {
            include_keys: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        DamageBackup {
            keys_late: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        // The import's own error, whole: not wrapped as a block that was not
        // merged.
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup is missing the encryption key for document "),
                // Grace's DocID sorts first: her document comes first.
                Text::reference("Grace"),
            ]),
        ),
        query("db1", "query { User { name } }", json!({ "User": [] })),
    ]);
}

/// A node whose HTTP server caps a backup import at a few bytes refuses a
/// larger backup before it restores anything; the embedded node has no cap.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.size")]
fn an_import_larger_than_the_servers_cap_is_refused_and_writes_nothing() {
    let mut actions = a_library_on_db0();
    actions.extend([
        NewNode {
            max_backup_size: Some(64),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refused("db1", "", "backup is larger than max_backup_size: 64 bytes"),
        query(
            "db1",
            "query { __type(name: \"User\") { name } }",
            json!({ "__type": null }),
        ),
    ]);
    run_on(&[ClientType::RustHttp, ClientType::Cli], actions);
}

/// A file whose definitions run past what an import holds, before its first
/// document, is refused before the node holds them all.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_refuses_a_prelude_larger_than_it_holds() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            prelude_padding: (32 << 20) + 1,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            "backup prelude is larger than an import holds: over 33554432 bytes of definitions and policies or 65536 records",
        ),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// Signatures no block names pile up no further than an import holds.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_refuses_more_signatures_than_it_holds() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            stray_signatures: 4097,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            "backup holds more than 4096 signatures whose blocks have not come",
        ),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A block whose signature the file does not hold fails with the block
/// named, and the error is the import's own.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_block_whose_signature_is_missing() {
    let mut actions = a_signed_library_on_db0();
    actions.extend([
        DamageBackup {
            unsigned: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup block "),
                Text::reference("unsigned"),
                Text::from(" has an invalid signature"),
            ]),
        ),
    ]);
    run(actions);
}

/// A block whose bytes are not the ones its CID names fails with the block
/// named, before anything of its document is merged.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_block_that_does_not_match_its_cid() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            tamper_block: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup block does not match its CID: "),
                Text::reference("tampered"),
            ]),
        ),
    ]);
    run(actions);
}

/// A file that fails at its first signed block, followed by megabytes the
/// node never reads: the CLI and the HTTP client report the import's error,
/// not the connection the node closed on the rest of the upload.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_that_fails_early_reports_its_error_over_http() {
    let mut actions = a_signed_library_on_db0();
    actions.extend([
        DamageBackup {
            unsigned: true,
            end_padding: 64 << 20,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup block "),
                Text::reference("unsigned"),
                Text::from(" has an invalid signature"),
            ]),
        ),
    ]);
    run_on(&[ClientType::RustHttp, ClientType::Cli], actions);
}

/// An import is not replication: a node whose replication filter refuses
/// Ada's document from peers restores it from a backup.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn an_import_restores_documents_the_replication_filter_refuses() {
    let mut actions = a_library_on_db0();
    actions.extend([
        NewNode {
            replication_filter: Some(Box::new(RefuseReplication {
                field: "name".into(),
                value: "Ada".into(),
            })),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", ""),
    ]);
    actions.extend(the_library("db1"));
    run_on(&[ClientType::InProcess], actions);
}

const METRIC: &str = "type Metric { label: String  ts: DateTime  value: Int }";

const ROLLUP: &str = r#"
    type MetricRollup @downsample(interval: "1h", timeField: "ts") {
        label: String
        source_doc_id: String
        source_height: Int
        window_start: DateTime
        window_end: DateTime
        count: Int
        sum: Int
        avg: Float
        min: Int
        max: Int
    }
"#;

/// A collection a downsampled view reads from refuses peers' documents, and
/// restores a backup's.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
#[mantra_macros::req_test("defra.backup.car.import.local")]
fn an_import_restores_a_downsample_sources_documents() {
    run(vec![
        node("db0"),
        collection("db0", METRIC),
        add(
            "db0",
            "Metric",
            json!({ "label": "cpu", "ts": "2020-01-01T00:00:00Z", "value": 7 }),
            "metric",
        ),
        export("db0", ""),
        node("db1"),
        collection("db1", METRIC),
        AddView {
            query: "Metric { label ts value }".into(),
            sdl: ROLLUP.into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", ""),
        query(
            "db1",
            "query { Metric { _docID value } }",
            json!({ "Metric": [{ "_docID": m::r("metric"), "value": 7 }] }),
        ),
    ]);
}

const WRITERS: &str = r#"
description: a test policy
name: writers
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader + writer
  - name: update
    expr: writer
  relations:
  - manages:
    - reader
    - writer
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
  - name: writer
    types:
    - actor
"#;

/// Identity 1's private document, exported to `first`; then identity 2,
/// granted `writer`, updates it, and it is exported to `second`.
fn a_document_a_writer_updated_on_db0() -> Vec<Actions> {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut doc = as_seed("db0", 1);
    doc.capture = captures([("doc", "/docID")]);
    vec![
        node("db0"),
        AddDACPolicy {
            policy: WRITERS.into(),
            common: policy,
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
            common: doc,
            ..Default::default()
        }
        .into(),
        export("db0", "first"),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "writer".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Shahzad Lone" }),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        export("db0", "second"),
    ]
}

/// A backup restores a writer's update to a document it creates, though
/// the writer's relationship comes after the update in the file.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_restores_a_writers_update_to_a_document_it_creates() {
    let mut actions = a_document_a_writer_updated_on_db0();
    actions.extend([
        node("db1"),
        import("db1", "second"),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad Lone" }] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A node that holds the document refuses an update its signer may not make
/// there, as it refuses a peer's.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_checks_updates_to_a_document_the_node_holds_as_a_peers() {
    let mut actions = a_document_a_writer_updated_on_db0();
    actions.extend([
        node("db1"),
        import("db1", "first"),
        refused(
            "db1",
            "second",
            "lacks update permission on protected document",
        ),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A relationship on a document the backup did not create is refused: a
/// file cannot grant access to the node's own documents.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_refuses_a_relationship_on_a_document_it_did_not_create() {
    let mut actions = a_private_document_on_db0();
    let mut other = as_seed("db0", 1);
    other.capture = captures([("other", "/docID")]);
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Fred" })),
            common: other,
            ..Default::default()
        }
        .into(),
        DamageBackup {
            relationship_object: Some("other".into()),
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup relationship names document "),
                Text::reference("other"),
                Text::from(", which this import did not create"),
            ]),
        ),
    ]);
    run(actions);
}

/// A backup cannot put a policy on a collection version the node serves
/// without one.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_policy_on_a_version_the_node_serves_without_one() {
    let mut actions = a_library_on_db0();
    actions.extend([
        node("db1"),
        import("db1", ""),
        export("db0", "second"),
        DamageBackup {
            file: "second".into(),
            version_policy: Some(("a-policy".into(), "users".into())),
            ..Default::default()
        }
        .into(),
        refused(
            "db1",
            "second",
            "a policy, but this node serves it without one",
        ),
        query(
            "db1",
            r#"query { User(filter: {name: {_eq: "Ada"}}) { age } }"#,
            json!({ "User": [{ "age": 37 }] }),
        ),
    ]);
    run(actions);
}

/// A policy record after the first document is out of order.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_policy_record_after_the_definitions() {
    let mut actions = a_private_document_on_db0();
    actions.extend([
        DamageBackup {
            policy_late: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            "backup policy record is out of order: it comes after the definitions ended",
        ),
    ]);
    run(actions);
}

/// A file with a recorded backup's header and another trailer is not the
/// backup the node imported: it fails once its trailer is read.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn an_import_refuses_a_recorded_header_with_another_trailer() {
    let mut actions = a_library_on_db0();
    actions.extend([
        node("db1"),
        import("db1", ""),
        DamageBackup {
            late_block: true,
            ..Default::default()
        }
        .into(),
        refused("db1", "", "backup was imported before with trailer CID "),
    ]);
    run(actions);
}

/// A block after every document's span is stored with the rest.
#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_stores_a_block_after_every_document() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            late_block: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", ""),
        WaitForBlocks {
            cids: vec![Text::reference("lateBlock")],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(the_library("db1"));
    run_on(&[ClientType::InProcess], actions);
}

/// A document purged from a `@branchable` collection keeps its history in
/// the collection's blocks, and the backup holds that history as plain
/// blocks with no document entry: the import stores them and the
/// collection's blocks, and the purged document does not come back.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn an_import_of_a_purged_branchable_document_leaves_it_purged() {
    run(vec![
        node("db0"),
        collection("db0", "type User @branchable { name: String }"),
        add("db0", "User", json!({ "name": "Ada" }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "gone"),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("gone")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        query(
            "db1",
            "query { User { _docID name } }",
            json!({ "User": [{ "_docID": m::r("ada"), "name": "Ada" }] }),
        ),
        query(
            "db1",
            Text::concat([
                Text::from(r#"query { User(docID: ""#),
                Text::reference("gone"),
                Text::from(r#"") { name } }"#),
            ]),
            json!({ "User": [] }),
        ),
    ]);
}

/// A record naming a document the import creates, whose head belongs to a
/// document the node holds, is refused before the head is merged: the
/// node's document keeps what it had.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_record_whose_head_belongs_to_another_document() {
    let mut actions = a_document_a_writer_updated_on_db0();
    let last = actions.pop().unwrap();
    let mut fresh = as_seed("db0", 1);
    fresh.capture = captures([("fresh", "/docID")]);
    actions.extend([
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Fresh" })),
            common: fresh,
            ..Default::default()
        }
        .into(),
        last,
        // Shahzad's record names Fresh's genesis, so the import would take
        // Shahzad as a document it creates.
        DamageBackup {
            file: "second".into(),
            forge_genesis: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", "first"),
        ImportBackup {
            file: "second".into(),
            expected_error: Some(Text::concat([
                Text::from("belongs to document "),
                Text::reference("doc"),
                Text::from(", not to document "),
                Text::reference("fresh"),
                Text::from(" its record names"),
            ])),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Users(filter: {name: {_ne: "Fresh"}}) { name } }"#.into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A relationship whose relation its policy does not declare is refused, as
/// one added on the node is.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_refuses_a_relationship_its_policy_does_not_declare() {
    let mut actions = a_private_document_on_db0();
    actions.extend([
        DamageBackup {
            relationship_relation: Some("admirer".into()),
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole("db1", "relation not found: admirer in resource users"),
    ]);
    run(actions);
}

/// A collection record naming a document's head is refused before the head
/// is merged: a collection record names no document, so the head would be
/// merged unchecked, and the node's document keeps what it had.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_collection_record_naming_a_documents_head() {
    let mut actions = a_document_a_writer_updated_on_db0();
    let mut collection = as_seed("db0", 1);
    collection.capture = captures([("users", "/collections/0/CollectionID")]);
    let mut head = as_seed("db0", 1);
    head.capture = captures([("head", "/data/Users/0/_version/0/cid")]);
    actions.extend([
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: collection,
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { _version { cid } } }".into(),
            expected_data: json!({ "Users": [{ "_version": [{ "cid": m::cid() }, { "cid": m::cid() }] }] }),
            common: head,
            ..Default::default()
        }
        .into(),
        // Shahzad's record turned into a collection record with its heads.
        DamageBackup {
            file: "second".into(),
            forge_coll: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", "first"),
        ImportBackup {
            file: "second".into(),
            expected_error: Some(Text::concat([
                Text::from("backup collection record for "),
                Text::reference("users"),
                Text::from(" names head "),
                Text::reference("head"),
                Text::from(", which belongs to document "),
                Text::reference("doc"),
            ])),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// The writer's updates since `first`, made [`UPDATES`] times over, so a
/// node whose merge depth is lowered takes the history walk; `Fresh`, a
/// document of its own, when `fresh`; then `second`, damaged as `damage`
/// says; `users`, `head` and `fresh` captured.
fn a_long_writer_history_on_db0(fresh: bool, damage: DamageBackup) -> Vec<Actions> {
    let mut actions = a_document_a_writer_updated_on_db0();
    actions.pop();
    let mut collection = as_seed("db0", 1);
    collection.capture = captures([("users", "/collections/0/CollectionID")]);
    actions.push(
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: collection,
            ..Default::default()
        }
        .into(),
    );
    for update in 0..UPDATES {
        actions.push(
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc"),
                doc_map: json!({ "name": format!("Shahzad Lone {update}") }),
                common: as_seed("db0", 2),
                ..Default::default()
            }
            .into(),
        );
    }
    let mut head = as_seed("db0", 1);
    head.capture = captures([("head", "/data/Users/0/_version/0/cid")]);
    let versions: Vec<Value> = (0..UPDATES + 2)
        .map(|_| json!({ "cid": m::cid() }))
        .collect();
    actions.push(
        Request {
            request: Text::concat([
                Text::from(r#"query { Users(filter: {_docID: {_eq: ""#),
                Text::reference("doc"),
                Text::from(r#""}}) { _version { cid } } }"#),
            ]),
            expected_data: json!({ "Users": [{ "_version": versions }] }),
            common: head,
            ..Default::default()
        }
        .into(),
    );
    if fresh {
        let mut fresh = as_seed("db0", 1);
        fresh.capture = captures([("fresh", "/docID")]);
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Fresh" })),
                common: fresh,
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([export("db0", "second"), damage.into()]);
    actions
}

/// Writer updates in [`a_long_writer_history_on_db0`]: more than the lowered
/// merge depth.
const UPDATES: usize = 6;

/// Imports `first`, then `second`, refused with `error`, into a node that
/// merges at most two blocks of a history in one go, so the writer's history
/// takes the history walk; Shahzad keeps the name he had.
fn refused_through_history(mut actions: Vec<Actions>, error: Text) {
    actions.extend([
        NewNode {
            network: true,
            start_args: vec!["--max-merge-depth".into(), "2".into()],
            development: Some(true),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db1", "first"),
        ImportBackup {
            file: "second".into(),
            expected_error: Some(error),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Users(filter: {name: {_ne: "Fresh"}}) { name } }"#.into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad" }] }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A collection record naming a document's head is refused when the head's
/// history is deeper than a merge walks at once, as when it is not.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn a_collection_record_naming_a_documents_long_history_is_refused() {
    let actions = a_long_writer_history_on_db0(
        false,
        DamageBackup {
            file: "second".into(),
            forge_coll: true,
            ..Default::default()
        },
    );
    refused_through_history(
        actions,
        Text::concat([
            Text::from("backup collection record for "),
            Text::reference("users"),
            Text::from(" names head "),
            Text::reference("head"),
            Text::from(", which belongs to document "),
            Text::reference("doc"),
        ]),
    );
}

/// A record whose head's long history belongs to another document is
/// refused, as when the history is short.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn a_record_naming_another_documents_long_history_is_refused() {
    let actions = a_long_writer_history_on_db0(
        true,
        DamageBackup {
            file: "second".into(),
            forge_genesis: true,
            ..Default::default()
        },
    );
    refused_through_history(
        actions,
        Text::concat([
            Text::from("backup head "),
            Text::reference("head"),
            Text::from(" belongs to document "),
            Text::reference("doc"),
            Text::from(", not to document "),
            Text::reference("fresh"),
            Text::from(" its record names"),
        ]),
    );
}
