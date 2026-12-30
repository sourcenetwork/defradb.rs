//! Importing a block backup (`defra.backup.car.import`): a backup exported
//! from one node imported into another, into a node that has data, again,
//! damaged, by whom, and over a capped HTTP server.

use integration_test::actions::shared::{
    IndexField, IndexSpec, Lens, LensModule, RefuseReplication,
};
use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, AddView, BlocksAbsent,
    Close, ConfigureMigration, ConnectPeers, DamageBackup, DeleteDoc, ExportBackup, GetCollections,
    ImportBackup, NewIndex, NewNode, PatchCollection, PurgeDocs, Request, Start, SyncDocs,
    UpdateDoc, WaitForBlocks,
};
use integration_test::m;
use integration_test::scenario::{captures, identity, Common, Eventually, Text};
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

fn networked(name: &str) -> Actions {
    NewNode {
        network: true,
        development: Some(true),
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

/// Restoring a total must not turn it into a new increment. The source
/// can send the same history again, then extend it with a fresh increment.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn a_restored_counter_counts_only_new_peer_increments() {
    let increment = |amount: i64| -> Actions {
        UpdateDoc {
            collection: "Meter".into(),
            doc_id: Text::reference("meter"),
            doc_map: json!({ "total": amount }),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    let sync = || -> Actions {
        SyncDocs {
            collection: "Meter".into(),
            doc_ids: vec![Text::reference("meter")],
            concurrency: 1,
            common: on("db1"),
            ..Default::default()
        }
        .into()
    };
    let reading = "query { Meter { _docID total _version { cid } } }";
    let restored = || {
        query(
            "db1",
            reading,
            json!({ "Meter": [{
                "_docID": m::r("meter"), "total": 3, "_version": m::r("history")
            }] }),
        )
    };
    run(vec![
        networked("db0"),
        collection("db0", "type Meter { total: Int @crdt(type: pncounter) }"),
        add("db0", "Meter", json!({ "total": 1 }), "meter"),
        increment(2),
        Request {
            request: reading.into(),
            expected_data: json!({ "Meter": [{
                "_docID": m::r("meter"), "total": 3,
                "_version": [{ "cid": m::cid() }, { "cid": m::cid() }]
            }] }),
            common: Common {
                capture: captures([("history", "/data/Meter/0/_version")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        networked("db1"),
        import("db1", ""),
        restored(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        sync(),
        restored(),
        sync(),
        restored(),
        increment(4),
        sync(),
        query(
            "db1",
            "query { Meter { _docID total } }",
            json!({ "Meter": [{ "_docID": m::r("meter"), "total": 7 }] }),
        ),
    ]);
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

/// A version record naming another collection than the one the node stores
/// the version under is refused before any document is written.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_version_record_naming_another_collection() {
    let mut users_version = on("db0");
    users_version.capture = captures([("users_version", "/collections/0/VersionID")]);
    let mut users = on("db0");
    users.capture = captures([("users", "/collections/0/CollectionID")]);
    let mut book = on("db0");
    book.capture = captures([("book", "/collections/0/CollectionID")]);
    let mut actions = a_library_on_db0();
    actions.extend([
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            common: users_version,
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("User".into()),
            filtered: true,
            common: users,
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Book".into()),
            filtered: true,
            common: book,
            ..Default::default()
        }
        .into(),
        export("db0", "second"),
        DamageBackup {
            file: "second".into(),
            version_collection: Some("book".into()),
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            file: "second".into(),
            expected_error: Some(Text::concat([
                Text::from("backup gives collection version "),
                Text::reference("users_version"),
                Text::from(" as collection "),
                Text::reference("book"),
                Text::from(", but the node holds it as collection "),
                Text::reference("users"),
            ])),
            whole_error: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A backup cut off after some of its frames fails without its trailer and
/// keeps the documents its whole frames held; importing the whole file
/// afterwards resumes it and finishes the import.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn a_cut_off_import_fails_and_the_whole_file_finishes_it() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            into: "cut.car".into(),
            cut_before_trailer: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused("db1", "cut.car", "backup is truncated: no trailer"),
        // The cut leaves out one document's last block: every user but one
        // at most is restored already.
        query(
            "db1",
            "query { User { name } }",
            json!({ "User": m::nonempty() }),
        ),
        import("db1", ""),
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
            expected_error: Some("the file is a JSON backup, which this version no longer imports: convert a Go DefraDB node's store with `defradb-convert <go-root> -o <file.car>` and import the backup it writes".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        query("db1", "query { User { name } }", json!({ "User": [] })),
        ImportBackup {
            import_content: "not a DefraDB backup".into(),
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

/// A refused import's blocks are the orphan sweep's once no import runs: a
/// persistent node sweeps them away after their TTL.
#[test]
#[mantra_macros::req_test("defra.orphan_gc.import")]
fn a_refused_imports_blocks_are_reclaimed_by_the_orphan_sweep() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            forge_parent: true,
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            database_dir: Some(String::new()),
            orphan_sweep: Some(integration_test::actions::OrphanSweepSpec {
                interval_millis: 100,
                ttl_millis: 1000,
            }),
            development: Some(true),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refused("db1", "", "which is not in the backup"),
        WaitForBlocks {
            cids: vec![Text::reference("forged")],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        BlocksAbsent {
            cids: vec![Text::reference("forged")],
            expected_data: json!({}),
            common: Common {
                node: Some("db1".into()),
                eventually: Some(Eventually {
                    timeout_millis: Some(5000),
                    interval_millis: Some(50),
                }),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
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

/// A backup holding more relationships than an import holds before it
/// stores them: the documents they are granted on merge in one batch, and
/// each relationship is stored after the mark that this import created its
/// document is written, not before it.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_restores_more_relationships_than_it_holds() {
    const DOCUMENTS: usize = 65;
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut actions: Vec<Actions> = vec![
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
    ];
    for n in 0..DOCUMENTS {
        let mut common = as_seed("db0", 1);
        common.capture = captures([(&format!("doc{n}"), "/docID")]);
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": format!("Ada {n}") })),
                common,
                ..Default::default()
            }
            .into(),
        );
    }
    for n in 0..DOCUMENTS {
        actions.push(
            AddDACActorRelationship {
                target_identity_seed: Some(2),
                collection: "Users".into(),
                doc_id: Text::reference(&format!("doc{n}")),
                relation: "reader".into(),
                expected_data: json!({ "existedAlready": false }),
                common: as_seed("db0", 1),
                ..Default::default()
            }
            .into(),
        );
    }
    let names: Vec<Value> = (0..DOCUMENTS)
        .map(|n| json!({ "name": format!("Ada {n}") }))
        .collect();
    actions.extend([
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": m::unordered(Value::Array(names)) }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Users(filter: {name: {_eq: "Ada 64"}}) { name } }"#.into(),
            expected_data: json!({ "Users": [{ "name": "Ada 64" }] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"query { Users(filter: {name: {_eq: "Ada 64"}}) { name } }"#.into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// `db0`, on local document ACP, with a policy and a `Users` collection under
/// it, `@branchable` when `branchable`: `owned` documents of identity 1,
/// `Ada 0` to `Ada <owned - 1>`, and `Open`, added with no identity, public.
/// Exported to the default backup, each section a frame of its own, so an
/// import applies it a frame at a time; `users` names the collection's ID
/// and `open` the public document's.
fn owned_and_open_documents_on_db0(owned: usize, branchable: bool) -> Vec<Actions> {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut users = on("db0");
    users.capture = captures([("users", "/collections/0/CollectionID")]);
    let mut open = on("db0");
    open.capture = captures([("open", "/docID")]);
    let directive = match branchable {
        true => r#"type Users @branchable @policy(id: ""#,
        false => r#"type Users @policy(id: ""#,
    };
    let mut actions: Vec<Actions> = vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(directive),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: users,
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Open" })),
            common: open,
            ..Default::default()
        }
        .into(),
    ];
    for n in 0..owned {
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": format!("Ada {n}") })),
                common: as_seed("db0", 1),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        export("db0", ""),
        DamageBackup {
            frame_each_section: true,
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// The names of the `Users` documents identity `seed` reads on `node`.
fn users_read_by(node: &str, seed: u64, names: Value) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": m::unordered(names) }),
        common: as_seed(node, seed),
        ..Default::default()
    }
}

/// The names of the `Users` documents an anonymous caller reads on `node`.
fn users_read_anonymously(node: &str, names: Value) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": m::unordered(names) }),
        common: on(node),
        ..Default::default()
    }
}

/// Every name of [`owned_and_open_documents_on_db0`]'s documents.
fn owned_and_open_names(owned: usize) -> Value {
    let mut names: Vec<Value> = (0..owned)
        .map(|n| json!({ "name": format!("Ada {n}") }))
        .collect();
    names.push(json!({ "name": "Open" }));
    Value::Array(names)
}

/// What an upload stopped before the file's relationships answers.
fn stopped() -> Value {
    json!({ "stopped": true, "header": m::cid() })
}

/// A document an import creates under a policy is closed from its commit
/// until its owner relationship lands, and a public one until every
/// relationship of the file is stored: a stranger reads none of them after
/// any frame of the upload, the frames after the first 64 relationships are
/// stored included, and reads the public one once the import ends.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_document_an_import_creates_is_never_public_while_the_import_runs() {
    const OWNED: usize = 65;
    let mut actions = owned_and_open_documents_on_db0(OWNED, false);
    actions.extend([
        node("db1"),
        ImportBackup {
            between_frames: Some(Box::new(users_read_by("db1", 3, json!([])))),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_by("db1", 1, owned_and_open_names(OWNED)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// An upload stopped before the file's relationships leaves the documents
/// it committed closed, the public one included: neither a stranger, an
/// anonymous caller nor their owner reads them. Two owned documents, so one
/// of them is committed and closed to its owner, whose relationship has not
/// landed. The same caller's import of the whole file then finishes it: the
/// owner reads their documents, and everyone the public one.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_stopped_imports_documents_stay_closed_until_its_caller_finishes_it() {
    let mut actions = owned_and_open_documents_on_db0(2, false);
    actions.extend([
        node("db1"),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        // The stop settles the two documents whose records ended before the
        // relationships, so an owned one is committed, closed to its owner.
        users_read_by("db1", 3, json!([])).into(),
        users_read_anonymously("db1", json!([])).into(),
        users_read_by("db1", 1, json!([])).into(),
        import("db1", ""),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_anonymously("db1", json!([{ "name": "Open" }])).into(),
        users_read_by("db1", 1, owned_and_open_names(2)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A run of the file that stalled after its documents' records, while a
/// second run of it by the same caller merged them, released what they
/// awaited and recorded the file, records nothing as it settles: whether a
/// document awaits its owner is read in the write that would record it, and
/// the second run merged them all. The stranger reads the public document,
/// the owner every document, and an export of the node runs.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_stalled_run_records_nothing_on_what_a_finished_run_merged() {
    let mut actions = owned_and_open_documents_on_db0(2, false);
    actions.extend([
        node("db1"),
        ImportBackup {
            before_relationships: Some(Box::new(ImportBackup {
                expected_data: json!({}),
                common: on("db1"),
                ..Default::default()
            })),
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_by("db1", 1, owned_and_open_names(2)).into(),
        export("db1", "again.car"),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A document whose genesis another caller's stopped run marked as its own
/// but never committed awaits its owner when a second caller's run commits
/// it: that run did not create it, so a relationship on it, or on any
/// document the first run committed, refuses the second run, and the
/// stranger reads none of the documents either run committed.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_document_another_callers_stopped_run_marked_stays_closed_after_a_refusal() {
    let mut actions = owned_and_open_documents_on_db0(2, false);
    actions.extend([
        node("db1"),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: as_seed("db1", 5),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_error: Some(Text::from(", which this import did not create")),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([])).into(),
        users_read_anonymously("db1", json!([])).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// The commits identity `seed` reads on `node`, or an anonymous identity
/// with none: none.
fn no_commits_read(node: &str, seed: Option<u64>) -> Request {
    Request {
        request: "query { _commits { cid } }".into(),
        expected_data: json!({ "_commits": [] }),
        common: match seed {
            Some(seed) => as_seed(node, seed),
            None => on(node),
        },
        ..Default::default()
    }
}

/// db0's backup of two owned documents and a public one, imported into db1
/// by an upload stopped before its relationships, so what it created awaits
/// its owner there; db1 exported to `carried.car`, which a fresh db2 imports
/// whole.
fn an_unfinished_import_exported_into_db2(branchable: bool) -> Vec<Actions> {
    let mut actions = owned_and_open_documents_on_db0(2, branchable);
    actions.extend([
        node("db1"),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        export("db1", "carried.car"),
        node("db2"),
        import("db2", "carried.car"),
    ]);
    actions
}

/// An export includes what an unfinished import created, with its lock: a
/// fresh node that imports it shows none of those documents or their commits
/// to a stranger, to the owner the unfinished file holds, or to an anonymous
/// identity.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_export_carries_an_unfinished_imports_locks_to_a_fresh_node() {
    let mut actions = an_unfinished_import_exported_into_db2(false);
    actions.extend([
        users_read_by("db2", 3, json!([])).into(),
        users_read_by("db2", 1, json!([])).into(),
        users_read_anonymously("db2", json!([])).into(),
        no_commits_read("db2", Some(3)).into(),
        no_commits_read("db2", Some(1)).into(),
        no_commits_read("db2", None).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A carried lock opens as the unfinished import would have: the same
/// caller's import of the unfinished file on the new node stores the owners
/// it holds, the owner reads every document, and a stranger only the one the
/// backup leaves public.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_carried_lock_opens_once_its_file_is_imported_on_the_new_node() {
    let mut actions = an_unfinished_import_exported_into_db2(false);
    actions.extend([
        import("db2", ""),
        users_read_by("db2", 1, owned_and_open_names(2)).into(),
        users_read_by("db2", 3, json!([{ "name": "Open" }])).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A `@branchable` collection an unfinished import created carries its own
/// lock the same way: on the fresh node nobody reads its documents or its
/// own commits, the would-be owner included, until the same caller imports
/// the unfinished file there and its owner lands.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_branchable_collections_lock_is_carried_by_an_export() {
    let mut actions = an_unfinished_import_exported_into_db2(true);
    actions.extend([
        users_read_by("db2", 3, json!([])).into(),
        users_read_by("db2", 1, json!([])).into(),
        users_read_anonymously("db2", json!([])).into(),
        no_collection_commits_read_by("db2", 3).into(),
        no_collection_commits_read_by("db2", 1).into(),
        import("db2", ""),
        users_read_by("db2", 3, json!([])).into(),
        users_read_by("db2", 1, owned_and_open_names(2)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A later file of the chain does not take a carried lock away: once the
/// unfinished import finishes on the exporting node, an incremental export
/// from there carries no lock, and its import on the new node gives the
/// owned documents their owner and keeps the one the backup leaves public
/// closed, until the same caller imports the unfinished file there.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_later_file_keeps_a_carried_lock_until_its_holder_is_imported() {
    let mut actions = an_unfinished_import_exported_into_db2(false);
    actions.extend([
        import("db1", ""),
        ExportBackup {
            file: "carried-inc.car".into(),
            parents: vec!["carried.car".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        import("db2", "carried-inc.car"),
        users_read_by("db2", 3, json!([])).into(),
        users_read_anonymously("db2", json!([])).into(),
        users_read_by("db2", 1, json!([{ "name": "Ada 0" }, { "name": "Ada 1" }])).into(),
        import("db2", ""),
        users_read_by("db2", 3, json!([{ "name": "Open" }])).into(),
        users_read_by("db2", 1, owned_and_open_names(2)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A run that stored every relationship takes away only what it gave an
/// owner. While it has not yet taken its records away, one of its owned
/// documents is purged and another run of the file creates it again, then
/// stops before its relationships. The first run then ends: the stranger
/// reads only the public document, and the file stays unrecorded, so the
/// same caller sending it again gives the document its owner.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_finished_run_keeps_closed_what_a_purge_let_another_run_create_again() {
    // Exactly one batch of relationships, stored before the trailer's frame.
    const OWNED: usize = 64;
    let mut actions = owned_and_open_documents_on_db0(OWNED, false);
    let mut ada = as_seed("db0", 1);
    ada.capture = captures([("ada", "/data/Users/0/_docID")]);
    actions.extend([
        Request {
            request: r#"query { Users(filter: {name: {_eq: "Ada 0"}}) { _docID } }"#.into(),
            common: ada,
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            before_trailer: vec![
                PurgeDocs {
                    collection: "Users".into(),
                    doc_ids: vec![Text::reference("ada")],
                    expected_count: Some(1),
                    common: on("db1"),
                    ..Default::default()
                }
                .into(),
                ImportBackup {
                    stop_before_relationships: true,
                    expected_data: stopped(),
                    common: on("db1"),
                    ..Default::default()
                }
                .into(),
            ],
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_anonymously("db1", json!([{ "name": "Open" }])).into(),
        import("db1", ""),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_by("db1", 1, owned_and_open_names(OWNED)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A purge ends what a document awaits: after an upload stopped before the
/// relationships, the public document it created is purged and added again
/// under the same DocID with no identity, and everyone reads it, as any
/// document added with no identity.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_purged_document_a_stopped_import_created_awaits_nothing_once_added_again() {
    let mut actions = owned_and_open_documents_on_db0(1, false);
    actions.extend([
        node("db1"),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_anonymously("db1", json!([])).into(),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("open")],
            expected_count: Some(1),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Open" })),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_anonymously("db1", json!([{ "name": "Open" }])).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// The collection's own commits on `node` that identity `seed` reads: none.
fn no_collection_commits_read_by(node: &str, seed: u64) -> Request {
    Request {
        request: "query { _commits(filter: {fieldName: {_eq: null}}) { cid } }".into(),
        expected_data: json!({ "_commits": [] }),
        common: as_seed(node, seed),
        ..Default::default()
    }
}

/// The documents an import creates in a `@branchable` collection with a
/// policy stay closed after an upload stopped before the relationships. On
/// the exporting node a stranger reads none of them, the collection's owner
/// holding it; on the importing node nobody owns the collection yet, and a
/// stranger still reads none. The same caller's import of the whole file
/// then gives the owner every document back, and the stranger still nothing.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_stopped_imports_branchable_documents_stay_closed_until_its_caller_finishes_it() {
    let mut actions = owned_and_open_documents_on_db0(1, true);
    actions.extend([
        users_read_by("db0", 3, json!([])).into(),
        node("db1"),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([])).into(),
        import("db1", ""),
        users_read_by("db1", 3, json!([])).into(),
        users_read_by("db1", 1, owned_and_open_names(1)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A `@branchable` collection with a policy that an import creates shows a
/// stranger none of its own commits at any point of the import: they merge
/// with the first 64 relationships, before the collection's owner, which
/// the file holds after its documents' owners, lands.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_branchable_collection_an_import_creates_shows_no_commit_before_its_owner_lands() {
    const OWNED: usize = 65;
    let mut actions = owned_and_open_documents_on_db0(OWNED, true);
    actions.extend([
        no_collection_commits_read_by("db0", 3).into(),
        node("db1"),
        ImportBackup {
            between_frames: Some(Box::new(no_collection_commits_read_by("db1", 3))),
            expected_data: json!({}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        no_collection_commits_read_by("db1", 3).into(),
        users_read_by("db1", 1, owned_and_open_names(OWNED)).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// An incremental never closes a document an earlier file of its chain
/// created: a public document of the full backup, updated since, stays
/// public while an incremental that holds its update runs, after that
/// incremental's upload stopped before its relationships, and after it
/// finishes.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_incremental_never_closes_a_document_an_earlier_file_created() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut open = on("db0");
    open.capture = captures([("open", "/docID")]);
    let mut actions: Vec<Actions> = vec![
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
            doc_map: Some(json!({ "name": "Open" })),
            common: open,
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        export("db0", "full.car"),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("open"),
            doc_map: json!({ "name": "Open again" }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ];
    // Documents the incremental creates, so the public one's record is not
    // its last and its span ends before the relationships.
    for n in 0..3 {
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": format!("Grace {n}") })),
                common: as_seed("db0", 1),
                ..Default::default()
            }
            .into(),
        );
    }
    let open_read = |node: &str| -> Actions {
        Request {
            request: "query { Users { _docID } }".into(),
            expected_data: json!({ "Users": [{ "_docID": m::r("open") }] }),
            common: on(node),
            ..Default::default()
        }
        .into()
    };
    actions.extend([
        ExportBackup {
            file: "inc.car".into(),
            parents: vec!["full.car".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        DamageBackup {
            file: "inc.car".into(),
            frame_each_section: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", "full.car"),
        open_read("db1"),
        ImportBackup {
            file: "inc.car".into(),
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        open_read("db1"),
        import("db1", "inc.car"),
        open_read("db1"),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A forged relationship past the file's first 64 refuses the import in a
/// later relationship transaction, after the first 64 relationships are
/// stored: no document the import created is public then, neither the one
/// whose owner relationship the refused transaction held nor the one the
/// backup gives no relationship. The whole file, unforged, then finishes
/// the import and opens the public document.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_relationship_refused_past_the_first_64_leaves_no_created_document_public() {
    const OWNED: usize = 65;
    let mut actions = owned_and_open_documents_on_db0(OWNED, false);
    actions.extend([
        DamageBackup {
            into: "forged.car".into(),
            forge_relationship_last: Some("users".into()),
            ..Default::default()
        }
        .into(),
        node("db1"),
        ImportBackup {
            file: "forged.car".into(),
            expected_error: Some(Text::concat([
                Text::from("backup relationship names collection "),
                Text::reference("users"),
                Text::from(", which this import did not create"),
            ])),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        users_read_by("db1", 3, json!([])).into(),
        import("db1", ""),
        users_read_by("db1", 3, json!([{ "name": "Open" }])).into(),
        users_read_by("db1", 1, owned_and_open_names(OWNED)).into(),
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

/// A file written again without its keys: both documents' blocks merge in
/// one batch with no key to open their encrypted field. The import stops on
/// the first of them in the file, with that document's own error, rather
/// than restore either without its field, and no document reads back.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.missing_key")]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
fn an_import_whose_keys_are_missing_stops_on_its_first_document() {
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
            keys_dropped: true,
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

/// An earlier document whose head names a parent the file does not hold
/// fails its merge, and a later document's head lookup fails for a genesis
/// the file does not hold: the import answers the earlier document's error,
/// the first failure in file order (`defra.backup.car.import`, the first
/// failure in file order; `INV_OwnError`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_answers_the_first_failure_in_file_order_over_a_later_missing_head() {
    let update = |name: &str| -> Actions {
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference(name),
            doc_map: json!({ "age": 37 }),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    let add = |name: &str| -> Actions {
        let mut common = on("db0");
        common.capture = captures([(name, "/docID")]);
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": name, "age": 36 })),
            common,
            ..Default::default()
        }
        .into()
    };
    run(vec![
        node("db0"),
        collection("db0", "type Users { name: String age: Int }"),
        add("ada"),
        add("grace"),
        update("ada"),
        update("grace"),
        export("db0", ""),
        DamageBackup {
            forge_parent: true,
            missing_later_genesis: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole("db1", left_out_parent()),
    ]);
}

/// A document whose head the file never holds is awaited while a later
/// document in the same trailer batch fails its merge: the earlier document's
/// missing head answers, the first failure in file order
/// (`defra.backup.car.import.batched`; `INV_OwnError`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.batched")]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_answers_an_earlier_awaited_missing_head_over_a_later_refusal() {
    let update = |name: &str| -> Actions {
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference(name),
            doc_map: json!({ "age": 37 }),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    let add = |name: &str| -> Actions {
        let mut common = on("db0");
        common.capture = captures([(name, "/docID")]);
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": name, "age": 36 })),
            common,
            ..Default::default()
        }
        .into()
    };
    run(vec![
        node("db0"),
        collection("db0", "type Users { name: String age: Int }"),
        add("ada"),
        add("grace"),
        update("ada"),
        update("grace"),
        export("db0", ""),
        DamageBackup {
            missing_head_on_first: true,
            forge_parent_later: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup head "),
                Text::reference("missingHead"),
                Text::from(" is not in the backup"),
            ]),
        ),
    ]);
}

/// A node whose HTTP server caps a backup import at a few bytes refuses a
/// larger backup before it restores anything; the embedded node has no cap.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.size", "defra.backup.car.import.refusal")]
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

/// A backup padded to tens of megabytes, sent to a node that caps imports at a
/// few bytes, is refused before it is read, and the client reads the 413 and
/// its reason instead of the connection the node closed on the rest of the
/// upload (`defra.backup.car.import.refusal`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.size", "defra.backup.car.import.refusal")]
fn a_large_import_over_the_servers_cap_is_refused_with_its_reason() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            end_padding: 64 << 20,
            ..Default::default()
        }
        .into(),
        NewNode {
            max_backup_size: Some(64),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refused("db1", "", "backup is larger than max_backup_size: 64 bytes"),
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
/// not the connection the node closed on the rest of the upload. The node
/// reads and drops what is left of the upload once it has answered
/// (`defra.backup.car.import.refusal`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import", "defra.backup.car.import.refusal")]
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
    a_writer_updated_on_db0(false)
}

/// [`a_document_a_writer_updated_on_db0`] on a `@branchable` `Users`: the
/// only collections a collection record may name.
fn a_branchable_document_a_writer_updated_on_db0() -> Vec<Actions> {
    a_writer_updated_on_db0(true)
}

fn a_writer_updated_on_db0(branchable: bool) -> Vec<Actions> {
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
                Text::from(match branchable {
                    true => r#"type Users @branchable @policy(id: ""#,
                    false => r#"type Users @policy(id: ""#,
                }),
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

/// An import merges an update to a document the node holds though the
/// update's signer may not update the document there: document access
/// control judges no block of a backup. The backup is the export as it is,
/// relationships and all: the owner's relationship, which db1 holds as it
/// stands, is accepted, and the writer's, which db1 does not hold, is
/// skipped and reported, and the import is recorded, so an incremental on
/// top of it imports. The owner reads each update; the writer, with no
/// relationship on db1, still reads nothing.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.admin")]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_merges_an_update_to_a_held_document_its_signer_may_not_make() {
    let mut actions = a_document_a_writer_updated_on_db0();
    // Signed commits, so the update names its signer: the writer's key in
    // process, db0's node key over HTTP and the CLI. Neither may update the
    // document on db1.
    actions[0] = NewNode {
        enable_signing: true,
        common: on("db0"),
        ..Default::default()
    }
    .into();
    let users = |seed: u64, expected_data: Value| -> Actions {
        Request {
            request: "query { Users { name } }".into(),
            expected_data,
            common: as_seed("db1", seed),
            ..Default::default()
        }
        .into()
    };
    // The writer's relationship, the one db1 does not hold.
    let skipped = |file: &str| -> Actions {
        ImportBackup {
            file: file.into(),
            expected_data: json!({
                "skipped": 1,
                "skippedRelationships": [{
                    "policy": m::r("policy"),
                    "resource": "users",
                    "object": m::r("doc"),
                    "relation": "writer",
                    "subject": identity::did(2),
                }],
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into()
    };
    actions.extend([
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Shahzad Lone Jr" }),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        ExportBackup {
            file: "third".into(),
            parents: vec!["second".into()],
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        node("db1"),
        import("db1", "first"),
        skipped("second"),
        users(1, json!({ "Users": [{ "name": "Shahzad Lone" }] })),
        users(2, json!({ "Users": [] })),
        skipped("third"),
        users(1, json!({ "Users": [{ "name": "Shahzad Lone Jr" }] })),
        users(2, json!({ "Users": [] })),
    ]);
    run(actions);
}

/// An import merges an update to a document the node holds with no
/// registration in its document access control.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.admin")]
fn an_import_merges_an_update_to_a_held_document_with_no_registration() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    // Added with no identity, unsigned, the document is registered to
    // nobody.
    let mut doc = on("db0");
    doc.capture = captures([("doc", "/docID")]);
    run(vec![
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
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: json!({ "name": "Shahzad Lone" }),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        export("db0", "second"),
        node("db1"),
        import("db1", "first"),
        import("db1", "second"),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Shahzad Lone" }] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
    ]);
}

/// Two document records naming the same head the file has not delivered yet
/// are refused: the second would otherwise replace the first record's owner
/// and hide a foreign head.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_two_records_naming_the_same_unheld_head() {
    let update = |capture: &str| -> Actions {
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference(capture),
            doc_map: json!({ "age": 2 }),
            common: on("db0"),
            ..Default::default()
        }
        .into()
    };
    run(vec![
        node("db0"),
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada" }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        add("db0", "User", json!({ "name": "Linus" }), "linus"),
        update("ada"),
        update("grace"),
        export("db0", ""),
        DamageBackup {
            two_records_one_head: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole(
            "db1",
            Text::concat([
                Text::from("backup names head "),
                Text::reference("repeatedHead"),
                Text::from(" in more than one document record"),
            ]),
        ),
    ]);
}

/// A relationship on a collection the node already served before the import
/// writes nothing, even when the caller may import and the backup names them
/// as its owner: the import created no such collection to restore ownership
/// onto, and the node does not hold that relationship, so it is skipped and
/// reported, and the import is recorded.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_skips_a_collection_relationship_on_a_collection_the_node_held() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut users = on("db0");
    users.capture = captures([("users", "/collections/0/CollectionID")]);
    let sdl = Text::concat([
        Text::from(r#"type Users @branchable @policy(id: ""#),
        Text::reference("policy"),
        Text::from(r#"", resource: "users") { name: String }"#),
    ]);
    let actions: Vec<Actions> = vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy.clone(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: sdl.clone(),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: users,
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        NewNode {
            database_dir: Some(String::new()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDACPolicy {
            policy: POLICY.into(),
            common: {
                let mut common = as_seed("db1", 1);
                common.capture = captures([("policy1", "/policyID")]);
                common
            },
            expected_data: json!({ "policyID": m::r("policy") }),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl,
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: {
                let mut common = on("db1");
                common.capture = captures([("users1", "/collections/0/CollectionID")]);
                common
            },
            expected_data: json!({ "collections": [m::object(json!({ "CollectionID": m::r("users") }))] }),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        integration_test::actions::AddNACActorRelationship {
            relation: "backup-import".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        integration_test::actions::AddNACActorRelationship {
            relation: "add-dac-relation".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        integration_test::actions::AddNACActorRelationship {
            relation: "get-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            expected_data: json!({
                "skipped": 1,
                "skippedRelationships": [{
                    "policy": m::r("policy"),
                    "resource": "users",
                    "object": m::r("users"),
                    "relation": "owner",
                    "subject": identity::did(2),
                }],
            }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        // The import gave seed 2 no ownership: it still cannot share the
        // collection.
        AddDACActorRelationship {
            target_identity_seed: Some(3),
            collection: "Users".into(),
            doc_id: Text::reference("users1"),
            relation: "reader".into(),
            expected_data: Value::Null,
            expected_error: Some("failed to add document actor relationship with acp".into()),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
    ];
    run(actions);
}

/// The collection a cut-off import by one caller activated is not one a
/// second caller's import created: the full backup's relationships on it
/// are refused for the second caller, while the first caller's own run
/// finishes and restores the owner.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_refuses_relationships_another_caller_created_on_a_cut_off_run() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut users = on("db0");
    users.capture = captures([("users", "/collections/0/CollectionID")]);
    let mut actions: Vec<Actions> = vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @branchable @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: users,
            ..Default::default()
        }
        .into(),
        export("db0", "full"),
        DamageBackup {
            file: "full".into(),
            into: "cut.car".into(),
            cut_before_trailer: true,
            ..Default::default()
        }
        .into(),
        NewNode {
            database_dir: Some(String::new()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ];
    let grant = |seed: u64, relation: &str| -> Actions {
        integration_test::actions::AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(seed),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into()
    };
    actions.extend([
        grant(2, "backup-import"),
        grant(2, "add-dac-relation"),
        grant(2, "get-collection"),
        grant(3, "backup-import"),
        // Caller 2's cut-off import activates the collection and marks it
        // created for them.
        ImportBackup {
            file: "cut.car".into(),
            expected_error: Some(Text::from("backup is truncated: no trailer")),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        // Caller 3's full import restores no relationship on it.
        ImportBackup {
            file: "full".into(),
            expected_error: Some(Text::concat([
                Text::from("backup relationship names collection "),
                Text::reference("users"),
                Text::from(", which this import did not create"),
            ])),
            whole_error: true,
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
        // Caller 3's refusal restored no ownership to the collection's
        // creator either.
        share_users(
            "db1",
            2,
            4,
            Err("failed to add document actor relationship with acp"),
        ),
        // Caller 2's own full import finishes and restores the owner.
        ImportBackup {
            file: "full".into(),
            expected_data: json!({}),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        share_users("db1", 2, 4, Ok(false)),
    ]);
    run(actions);
}

/// A relationship on a document no import of the file or its chain created
/// writes nothing: a file cannot grant access to a document it did not
/// create. Both relationships, renamed onto a document db1 does not hold,
/// are skipped and reported.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_skips_a_relationship_on_a_document_it_did_not_create() {
    let mut actions = a_private_document_on_db0();
    let mut other = as_seed("db0", 1);
    other.capture = captures([("other", "/docID")]);
    let relationship = |relation: &str, seed: u64| -> Value {
        json!({
            "policy": m::r("policy"),
            "resource": "users",
            "object": m::r("other"),
            "relation": relation,
            "subject": identity::did(seed),
        })
    };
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
        ImportBackup {
            expected_data: json!({
                "skipped": 2,
                "skippedRelationships": m::unordered(json!([
                    relationship("owner", 1),
                    relationship("reader", 2),
                ])),
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

/// A second caller's create does not overwrite the created mark a cut-off
/// import by another caller left, so the second caller is still refused the
/// document's owner relationship and gains no ownership of it. The first
/// caller's full import still restores the owner.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_cut_off_imports_mark_stays_with_its_caller() {
    // A document with enough history to fill and flush one import write
    // batch after its genesis record, so a cut at 256 blocks stores the
    // document's blocks and genesis mark in one batch before its head is
    // merged: one create plus one update of 140 fields gives 282 blocks.
    const FIELD_COUNT: usize = 140;
    let fields: Vec<String> = (0..FIELD_COUNT).map(|n| format!("f{n}")).collect();
    let mut created = serde_json::Map::new();
    let mut updated = serde_json::Map::new();
    for field in &fields {
        created.insert(field.clone(), json!("first"));
        updated.insert(field.clone(), json!("second"));
    }
    let fields_sdl = fields
        .iter()
        .map(|field| format!("{field}: String"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut doc = as_seed("db0", 3);
    doc.capture = captures([("doc", "/docID")]);
    let mut actions: Vec<Actions> = vec![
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
                Text::from(format!(r#"", resource: "users") {{ {fields_sdl} }}"#)),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(Value::Object(created)),
            common: doc,
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            doc_map: Value::Object(updated),
            common: as_seed("db0", 3),
            ..Default::default()
        }
        .into(),
        export("db0", "full"),
        DamageBackup {
            file: "full".into(),
            into: "cut.car".into(),
            cut_after_document_blocks: Some(256),
            ..Default::default()
        }
        .into(),
        NewNode {
            database_dir: Some(String::new()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
    ];
    let grant = |seed: u64, relation: &str| -> Actions {
        integration_test::actions::AddNACActorRelationship {
            relation: relation.into(),
            target_identity_seed: Some(seed),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into()
    };
    for relation in ["backup-import", "add-dac-relation", "get-collection"] {
        actions.push(grant(2, relation));
        actions.push(grant(3, relation));
    }
    actions.extend([
        // Caller 2's cut-off import stores the document's blocks and its
        // genesis mark, for caller 2, before the trailer.
        ImportBackup {
            file: "cut.car".into(),
            expected_error: Some(Text::from("backup is truncated: no trailer")),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        // Caller 3's full import neither claims the document nor overwrites
        // caller 2's mark, so its owner relationship is refused.
        ImportBackup {
            file: "full".into(),
            expected_error: Some(Text::concat([
                Text::from("backup relationship names document "),
                Text::reference("doc"),
                Text::from(", which this import did not create"),
            ])),
            whole_error: true,
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
        // Caller 3 is not the document's owner after its refused import.
        AddDACActorRelationship {
            target_identity_seed: Some(4),
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            expected_error: Some("failed to add document actor relationship with acp".into()),
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
        // Caller 2's own full import finishes and restores the owner.
        ImportBackup {
            file: "full".into(),
            expected_data: json!({}),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(4),
            collection: "Users".into(),
            doc_id: Text::reference("doc"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db1", 3),
            ..Default::default()
        }
        .into(),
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
/// merged unchecked, and the node's document keeps what it had. The record
/// names a `@branchable` collection, the only kind a collection record may
/// name, so it is the head that is refused.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_collection_record_naming_a_documents_head() {
    let mut actions = a_branchable_document_a_writer_updated_on_db0();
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
    a_long_writer_history_on(a_document_a_writer_updated_on_db0(), fresh, damage)
}

/// [`a_long_writer_history_on_db0`] on a `@branchable` `Users`.
fn a_branchable_long_writer_history_on_db0(damage: DamageBackup) -> Vec<Actions> {
    a_long_writer_history_on(
        a_branchable_document_a_writer_updated_on_db0(),
        false,
        damage,
    )
}

fn a_long_writer_history_on(
    mut actions: Vec<Actions>,
    fresh: bool,
    damage: DamageBackup,
) -> Vec<Actions> {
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
/// history is deeper than a merge walks at once, as when it is not; the
/// record names a `@branchable` collection, so it is the head that is
/// refused.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn a_collection_record_naming_a_documents_long_history_is_refused() {
    let actions = a_branchable_long_writer_history_on_db0(DamageBackup {
        file: "second".into(),
        forge_coll: true,
        ..Default::default()
    });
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

/// The error an import of a backup whose head names a parent the file does
/// not hold fails with, the forged head and its missing parent captured.
fn left_out_parent() -> Text {
    Text::concat([
        Text::from("backup block "),
        Text::reference("forged"),
        Text::from(" names "),
        Text::reference("ghost"),
        Text::from(", which is not in the backup"),
    ])
}

/// A head that merges two parents, one of which the backup left out, is
/// refused, though its other parent reaches the document's genesis.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_head_whose_parent_the_backup_left_out() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            forge_parent: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        refused_whole("db1", left_out_parent()),
    ]);
    run(actions);
}

/// A head whose parent the backup left out is refused when the head's
/// history is deeper than a merge walks at once, as when it is not.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.integrity")]
fn an_import_refuses_a_long_history_whose_parent_the_backup_left_out() {
    let mut actions = a_library_on_db0();
    actions.extend([
        DamageBackup {
            forge_parent: true,
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            start_args: vec!["--max-merge-depth".into(), "2".into()],
            development: Some(true),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        refused_whole("db1", left_out_parent()),
    ]);
    run(actions);
}

/// A document a backup purged from a `@branchable` collection keeps its
/// history there as plain blocks; a backup taken before the purge, imported
/// after that one, restores the document from the history the node holds.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn an_import_from_before_a_purge_restores_the_document_a_later_backup_purged() {
    let mut users = on("db1");
    users.unordered = vec!["/data/User".into()];
    run(vec![
        node("db0"),
        collection("db0", "type User @branchable { name: String }"),
        add("db0", "User", json!({ "name": "Ada" }), "ada"),
        add("db0", "User", json!({ "name": "Grace" }), "grace"),
        export("db0", "before"),
        PurgeDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("grace")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", "after"),
        node("db1"),
        import("db1", "after"),
        import("db1", "before"),
        Request {
            request: "query { User { _docID name } }".into(),
            expected_data: json!({ "User": [
                { "_docID": m::r("ada"), "name": "Ada" },
                { "_docID": m::r("grace"), "name": "Grace" },
            ] }),
            common: users,
            ..Default::default()
        }
        .into(),
    ]);
}

/// A policied document purged from a `@branchable` collection keeps its
/// blocks in the collection's history, but the node no longer holds the
/// document: a backup taken before the purge, imported into the same node,
/// creates it again with its owner, so it stays private to that owner rather
/// than coming back unregistered, and so public
/// (`defra.backup.car.import.access_control`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_restores_the_owner_of_a_document_purged_from_a_branchable_collection() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut ada = as_seed("db0", 1);
    ada.capture = captures([("ada", "/docID")]);
    run(vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @branchable @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Ada" })),
            common: ada,
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("ada")],
            expected_count: Some(1),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        // The owner relationship is restored, not skipped.
        import("db0", ""),
        // A stranger reads nothing; the owner reads the document and, owning
        // it, may grant it.
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db0", 2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Ada" }] }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(2),
            collection: "Users".into(),
            doc_id: Text::reference("ada"),
            relation: "reader".into(),
            expected_data: json!({ "existedAlready": false }),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
    ]);
}

/// A document purged from a `@branchable` collection keeps its blocks merged
/// with no owner, so the import that creates it again records that it
/// awaits its owner: the write that records it reads it as not held, since
/// no document of the node owns its genesis. The collection's owner, who
/// reads none of the documents another identity owns, reads none of them
/// after an upload stopped before the relationships either: with no record
/// the collection's policy would judge them, unregistered, and let it read
/// them. The whole file then gives their owner them back.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_stopped_import_keeps_closed_what_a_branchable_purge_removed() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut actions: Vec<Actions> = vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @branchable @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
    ];
    for name in ["Ada", "Grace"] {
        let mut added = as_seed("db0", 3);
        added.capture = captures([(name, "/docID")]);
        actions.push(
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": name })),
                common: added,
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        users_read_by("db0", 1, json!([])).into(),
        export("db0", ""),
        DamageBackup {
            frame_each_section: true,
            ..Default::default()
        }
        .into(),
        PurgeDocs {
            collection: "Users".into(),
            doc_ids: vec![Text::reference("Ada"), Text::reference("Grace")],
            expected_count: Some(2),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ImportBackup {
            stop_before_relationships: true,
            expected_data: stopped(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        users_read_by("db0", 1, json!([])).into(),
        users_read_by("db0", 2, json!([])).into(),
        import("db0", ""),
        users_read_by("db0", 1, json!([])).into(),
        users_read_by("db0", 3, json!([{ "name": "Ada" }, { "name": "Grace" }])).into(),
    ]);
    run_on(&[ClientType::InProcess], actions);
}

/// A second backup that names another owner for a document the node holds,
/// the same DocID added on another node by another identity, grants that
/// identity nothing: its owner relationship is skipped and reported, the
/// node's owner keeps the document, and the other identity neither reads
/// it nor grants it (`defra.backup.car.import.access_control`).
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn a_second_backup_naming_another_owner_for_a_held_document_grants_nothing() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut ada = as_seed("db0", 1);
    ada.capture = captures([("ada", "/docID")]);
    // The same policy, collection and document on `node`, added by `seed`.
    let populated = |node: &str, seed: u64, first: bool| -> Vec<Actions> {
        vec![
            self::node(node),
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: if first {
                    Value::Null
                } else {
                    json!({ "policyID": m::r("policy") })
                },
                common: if first {
                    policy.clone()
                } else {
                    as_seed(node, seed)
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(r#"type Users @policy(id: ""#),
                    Text::reference("policy"),
                    Text::from(r#"", resource: "users") { name: String }"#),
                ]),
                common: as_seed(node, seed),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Ada" })),
                expected_data: if first {
                    Value::Null
                } else {
                    json!({ "docID": m::r("ada") })
                },
                common: if first {
                    ada.clone()
                } else {
                    as_seed(node, seed)
                },
                ..Default::default()
            }
            .into(),
            export(node, node),
        ]
    };
    let mut actions = populated("db0", 1, true);
    actions.extend(populated("db2", 2, false));
    actions.extend([
        node("db1"),
        import("db1", "db0"),
        ImportBackup {
            file: "db2".into(),
            expected_data: json!({
                "skipped": 1,
                "skippedRelationships": [{
                    "policy": m::r("policy"),
                    "resource": "users",
                    "object": m::r("ada"),
                    "relation": "owner",
                    "subject": identity::did(2),
                }],
            }),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [] }),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name } }".into(),
            expected_data: json!({ "Users": [{ "name": "Ada" }] }),
            common: as_seed("db1", 1),
            ..Default::default()
        }
        .into(),
        AddDACActorRelationship {
            target_identity_seed: Some(3),
            collection: "Users".into(),
            doc_id: Text::reference("ada"),
            relation: "reader".into(),
            expected_error: Some("actor is not a manager of relation".into()),
            common: as_seed("db1", 2),
            ..Default::default()
        }
        .into(),
    ]);
    run(actions);
}

const UNIQUE_USERS: &str = "type User { name: String @index(unique: true) age: Int }";

fn indexed_alice() -> Actions {
    query(
        "db1",
        r#"query @explain(type: execute) { User(filter: {name: {_eq: "alice"}}) { _docID age } }"#,
        m::explain_scan(json!({ "indexFetches": 1 })),
    )
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn a_restored_unique_index_finds_its_document_and_refuses_a_duplicate() {
    let alice = || {
        query(
            "db1",
            r#"query { User(filter: {name: {_eq: "alice"}}) { _docID age } }"#,
            json!({ "User": [{ "_docID": m::r("alice"), "age": 1 }] }),
        )
    };
    run(vec![
        node("db0"),
        collection("db0", UNIQUE_USERS),
        add("db0", "User", json!({ "name": "alice", "age": 1 }), "alice"),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        indexed_alice(),
        alice(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "alice", "age": 2 })),
            expected_error: Some(
                "can not index a doc's field(s) that violates unique index".into(),
            ),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        alice(),
        query(
            "db1",
            "query { User { _docID name age } }",
            json!({ "User": [{ "_docID": m::r("alice"), "name": "alice", "age": 1 }] }),
        ),
    ]);
}

/// Import into an existing collection merges histories, unlike a local add.
/// Both holders survive, but only the smaller public ID owns the index entry.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn a_populated_restore_indexes_the_same_winner_as_a_peer_merge() {
    let lookup = |name: &str, id: &str, age: i64| {
        query(
            "db1",
            format!(r#"query {{ User(filter: {{name: {{_eq: "{name}"}}}}) {{ _docID age }} }}"#),
            json!({ "User": [{ "_docID": m::r(id), "age": age }] }),
        )
    };
    run(vec![
        node("db0"),
        collection("db0", UNIQUE_USERS),
        add("db0", "User", json!({ "name": "bob", "age": 3 }), "bob"),
        add(
            "db0",
            "User",
            json!({ "name": "alice", "age": 2 }),
            "incoming",
        ),
        add("db0", "User", json!({ "name": "zed", "age": 4 }), "zed"),
        export("db0", ""),
        node("db1"),
        collection("db1", UNIQUE_USERS),
        add("db1", "User", json!({ "name": "alice", "age": 1 }), "local"),
        import("db1", ""),
        query(
            "db1",
            "query { User(order: {age: ASC}) { _docID name age } }",
            json!({ "User": [
                { "_docID": m::r("local"), "name": "alice", "age": 1 },
                { "_docID": m::r("incoming"), "name": "alice", "age": 2 },
                { "_docID": m::r("bob"), "name": "bob", "age": 3 },
                { "_docID": m::r("zed"), "name": "zed", "age": 4 }
            ] }),
        ),
        // Derive the winner without consulting the unique name index.
        Request {
            request: "query { User(filter: {age: {_le: 2}}, order: {_docID: ASC}) { _docID age } }"
                .into(),
            expected_data: json!({ "User": m::all(json!([
                m::unordered(json!([
                    { "_docID": m::r("local"), "age": 1 },
                    { "_docID": m::r("incoming"), "age": 2 }
                ])),
                m::sorted_strings("_docID")
            ])) }),
            common: Common {
                capture: captures([("winner", "/data/User/0")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        indexed_alice(),
        query(
            "db1",
            r#"query { User(filter: {name: {_eq: "alice"}}) { _docID age } }"#,
            json!({ "User": [m::r("winner")] }),
        ),
        lookup("bob", "bob", 3),
        lookup("zed", "zed", 4),
    ]);
}

/// A full-text index comes back on an empty node and scores as it did.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn an_import_restores_a_full_text_index() {
    run(vec![
        node("db0"),
        collection("db0", "type Article { title: String @fulltext }"),
        add(
            "db0",
            "Article",
            json!({ "title": "Restoring a backup" }),
            "a",
        ),
        add("db0", "Article", json!({ "title": "Cooking" }), "b"),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        query(
            "db1",
            r#"query { Article(order: {title: ASC}) { title score: BM25(query: "backup", fields: ["title"]) } }"#,
            json!({ "Article": [
                { "title": "Cooking", "score": 0.0 },
                { "title": "Restoring a backup", "score": m::positive() },
            ] }),
        ),
    ]);
}

/// A unique index the node cannot build over the documents it holds is
/// refused, and refused again when the import runs again: the backup's
/// documents would be restored without the index answering for them.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_unique_index_the_nodes_documents_break() {
    let error = "backup index by_name on collection User could not be built: ";
    run(vec![
        node("db0"),
        collection("db0", LIBRARY),
        add("db0", "User", json!({ "name": "Ada" }), "ada"),
        NewIndex {
            collection: "User".into(),
            index: IndexSpec {
                name: "by_name".into(),
                unique: true,
                fields: vec![IndexField {
                    name: "name".into(),
                    descending: false,
                }],
                ..Default::default()
            },
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        node("db1"),
        collection("db1", LIBRARY),
        add("db1", "User", json!({ "name": "Zed", "age": 1 }), "zed"),
        add(
            "db1",
            "User",
            json!({ "name": "Zed", "age": 2 }),
            "zed_again",
        ),
        refused("db1", "", error),
        refused("db1", "", error),
        query(
            "db1",
            r#"query { User(filter: {name: {_eq: "Ada"}}) { name } }"#,
            json!({ "User": [] }),
        ),
    ]);
}

/// A relationship on the `@branchable` collection `Users`, by identity
/// `seed` on `node`, for identity `target`, with what it answers.
fn share_users(node: &str, seed: u64, target: u64, expected: Result<bool, &str>) -> Actions {
    let (expected_data, expected_error) = match expected {
        Ok(existed) => (json!({ "existedAlready": existed }), None),
        Err(error) => (Value::Null, Some(error.into())),
    };
    AddDACActorRelationship {
        target_identity_seed: Some(target),
        collection: "Users".into(),
        doc_id: Text::reference("users"),
        relation: "reader".into(),
        expected_data,
        expected_error,
        common: as_seed(node, seed),
        ..Default::default()
    }
    .into()
}

/// A `@branchable` collection with a policy comes back with its owner, the
/// identity that created it, and a relationship granted on the collection:
/// on the importing node its owner shares it and nobody else can.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.access_control")]
fn an_import_restores_a_branchable_collections_owner() {
    let mut policy = as_seed("db0", 1);
    policy.capture = captures([("policy", "/policyID")]);
    let mut users = on("db0");
    users.capture = captures([("users", "/collections/0/CollectionID")]);
    run(vec![
        node("db0"),
        AddDACPolicy {
            policy: POLICY.into(),
            common: policy,
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type Users @branchable @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: users,
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: as_seed("db0", 1),
            ..Default::default()
        }
        .into(),
        share_users("db0", 1, 2, Ok(false)),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        // The grant came back with the owner who made it.
        share_users("db1", 1, 2, Ok(true)),
        share_users("db1", 1, 3, Ok(false)),
        share_users(
            "db1",
            4,
            5,
            Err("failed to add document actor relationship with acp"),
        ),
    ]);
}

const LOG: &str = "type Log @branchable { n: Int }";

/// The collection's own commits, the ones with no field (a document's
/// composite commit is `_C`'s), oldest first: its history is one chain on
/// the node that wrote it.
const LOG_COMMITS: &str =
    "query { _commits(filter: {fieldName: {_eq: null}}, order: {height: ASC}) { cid height } }";

/// `node` serves `Log` as `branchable` is, by its collection version.
fn log_is_branchable(node: &str, branchable: bool) -> Actions {
    GetCollections {
        collection_name: Some("Log".into()),
        filtered: true,
        expected_data: json!({
            "collections": [m::object(json!({ "Name": "Log", "IsBranchable": branchable }))],
        }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// A `@branchable` collection without a governance root comes back
/// `@branchable` with the same collection commits.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn an_import_restores_a_branchable_collection_and_its_commits() {
    let commits = json!({
        "_commits": [
            { "cid": m::same("log1"), "height": 1 },
            { "cid": m::same("log2"), "height": 2 },
            { "cid": m::same("log3"), "height": 3 },
        ],
    });
    run(vec![
        node("db0"),
        collection("db0", LOG),
        add("db0", "Log", json!({ "n": 1 }), "one"),
        add("db0", "Log", json!({ "n": 2 }), "two"),
        UpdateDoc {
            collection: "Log".into(),
            doc_id: Text::reference("one"),
            doc_map: json!({ "n": 3 }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        query("db0", LOG_COMMITS, commits.clone()),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        log_is_branchable("db1", true),
        query("db1", LOG_COMMITS, commits),
    ]);
}

/// A backup that would make a collection the node serves as a plain one
/// `@branchable` is refused before any document is written: its documents
/// have no collection history to join. `@branchable` is in a collection's
/// identity, so a plain `Log` and a `@branchable` `Log` are two collections;
/// a record saying branchable over the plain collection's own definition is
/// the case this refusal still catches.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_to_make_a_plain_collection_branchable() {
    run(vec![
        node("db0"),
        collection("db0", "type Log { n: Int }"),
        add("db0", "Log", json!({ "n": 1 }), "one"),
        export("db0", ""),
        DamageBackup {
            version_branchable: true,
            ..Default::default()
        }
        .into(),
        node("db1"),
        collection("db1", "type Log { n: Int }"),
        refused(
            "db1",
            "",
            "@branchable, but this node serves it as a plain collection",
        ),
        log_is_branchable("db1", false),
        query("db1", "query { Log { n } }", json!({ "Log": [] })),
    ]);
}

/// A backup of a `@branchable` collection imported into a node that serves a
/// plain collection of the same name is refused before any document is
/// written: branchability is in the collection's identity, so the two have
/// different collection IDs.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.populated")]
fn an_import_refuses_a_branchable_collection_over_a_plain_one() {
    run(vec![
        node("db0"),
        collection("db0", LOG),
        add("db0", "Log", json!({ "n": 1 }), "one"),
        export("db0", ""),
        node("db1"),
        collection("db1", "type Log { n: Int }"),
        refused(
            "db1",
            "",
            "collection Log exists with a different collection ID",
        ),
        log_is_branchable("db1", false),
        query("db1", "query { Log { n } }", json!({ "Log": [] })),
    ]);
}

/// The update a refused import stored and did not merge is one the node
/// still takes from a peer that holds it: db1 imports `first`, refuses the
/// backup `second` of Ada's update, its head forged, and syncs Ada from db0.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.resume")]
fn a_peer_brings_an_update_a_refused_import_held() {
    run(vec![
        networked("db0"),
        collection("db0", "type User { name: String age: Int }"),
        add("db0", "User", json!({ "name": "Ada" }), "ada"),
        export("db0", "first"),
        UpdateDoc {
            collection: "User".into(),
            doc_id: Text::reference("ada"),
            doc_map: json!({ "name": "Ada L" }),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", "second"),
        DamageBackup {
            file: "second".into(),
            forge_parent: true,
            ..Default::default()
        }
        .into(),
        networked("db1"),
        import("db1", "first"),
        refused("db1", "second", "which is not in the backup"),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        SyncDocs {
            collection: "User".into(),
            doc_ids: vec![Text::reference("ada")],
            concurrency: 1,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        query(
            "db1",
            "query { User { name } }",
            json!({ "User": [{ "name": "Ada L" }] }),
        ),
    ]);
}

/// A lens with 60,000 arguments besides its own, `k0: 0`, `k1: 0` and so on,
/// near the about 69,000 one state record holds (each argument is charged
/// about 490 bytes), comes back whole: the restored node runs a document
/// written before the migration through the same lens as the source. With
/// every argument, the lens runs out of the fuel a document may use on both
/// nodes; one restored without its added arguments migrates the document.
#[test]
#[mantra_macros::req_test("defra.backup.car.import.faithful")]
fn an_import_restores_a_lens_with_large_arguments() {
    let version = |name: &str| -> Actions {
        GetCollections {
            collection_name: Some("Users".into()),
            filtered: true,
            common: Common {
                node: Some("db0".into()),
                capture: captures([(name, "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let mut arguments = serde_json::Map::new();
    arguments.insert("dst".into(), json!("note"));
    arguments.insert("value".into(), json!("migrated"));
    for index in 0..60_000 {
        arguments.insert(format!("k{index}"), json!(0));
    }
    run(vec![
        node("db0"),
        collection("db0", "type Users { name: String }"),
        version("v1"),
        add("db0", "Users", json!({ "name": "Ada" }), "ada"),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":11}}]"#
                .into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        version("v2"),
        ConfigureMigration {
            source_version_id: Text::reference("v1"),
            destination_version_id: Text::reference("v2"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: Value::Object(arguments),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        export("db0", ""),
        node("db1"),
        import("db1", ""),
        migrated_past_its_fuel("db0"),
        migrated_past_its_fuel("db1"),
    ]);
}

/// A query of node `node`'s users, refused as the lens with 60,000 arguments
/// runs out of fuel migrating one.
fn migrated_past_its_fuel(node: &str) -> Actions {
    Request {
        request: "query { Users { name note } }".into(),
        expected_error: Some("lens transform ran out of fuel for one document".into()),
        common: on(node),
        ..Default::default()
    }
    .into()
}
