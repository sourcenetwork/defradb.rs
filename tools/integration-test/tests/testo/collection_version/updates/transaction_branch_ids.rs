use integration_test::actions::{
    AddCollection, DeleteCollection, GetCollections, PatchCollection, Request,
    SetActiveCollectionVersion, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

const BASE: &str = "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu";
// The same two branches committed separately in with_version_branch.
const EMAIL: &str = "bafyreigvzkfdc4y2ppvvpmmdw3t7kv4nd5dgfh5jfytef3kbzem6po55zu";
const PHONE: &str = "bafyreifwalt5gom7ldime4phszmbxymn5jrtkx33ujw7ovvjmdzpat5yzm";
const STALE_EMAIL: &str = "bafyreihnxagyvpuaplfljqjhf4sbx6wr3vnkhq2r7aiklczcwhwj6453iu";
const REFRESHED_PHONE: &str = "bafyreihd7xrrwjknriompb6itz7fjiwfdge3ntmdehgpyxnbimpjtkmlhu";

fn add_field(name: &str) -> Value {
    json!({
        "op": "add", "path": format!("/{BASE}/Fields/-"),
        "value": { "Name": name, "Kind": 11 },
    })
}

fn set_active(collection: &str, active: bool) -> Value {
    json!({ "op": "replace", "path": format!("/{collection}/IsActive"), "value": active })
}

fn patch(ops: Value) -> PatchCollection {
    PatchCollection {
        txn: Some(0),
        patch: ops.to_string().into(),
        ..Default::default()
    }
}

fn autocommit_patch(ops: Value) -> PatchCollection {
    PatchCollection {
        patch: ops.to_string().into(),
        ..Default::default()
    }
}

fn branch(version_id: &str, active: bool) -> GetCollections {
    GetCollections {
        version_id: Some(version_id.into()),
        filtered: true,
        expected_data: json!({
            "collections": [m::object(json!({
                "Name": "Users",
                "VersionID": version_id,
                "IsActive": active,
                "PreviousVersion": { "SourceCollectionID": BASE, "Transform": null },
            }))],
        }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_branch_ids")]
fn two_patches_from_the_same_version_keep_their_ids() {
    // Go accepts the deactivation of a collection with documents. Rust uses
    // the refusal to exercise rollback after the Users head has been staged.
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Other { name: String }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Other(input: {name: "kept"}) { name } }"#.into(),
                expected_data: json!({ "add_Other": [{ "name": "kept" }] }),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(json!([add_field("email"), set_active(BASE, false)])).into(),
            // Both changes request deactivation and Users is first, so its
            // new head is staged before Other refuses to deactivate.
            PatchCollection {
                expected_error: Some("invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version".into()),
                ..patch(json!([
                    add_field("abandoned"),
                    set_active(BASE, false),
                    set_active("Other", false),
                ]))
            }
            .into(),
            patch(json!([add_field("phone"), set_active(BASE, true)])).into(),
            TxnCommit::default().into(),
            branch(EMAIL, false).into(),
            branch(PHONE, true).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_recreate")]
fn a_collection_recreated_in_the_same_transaction_stays_visible() {
    let sdl = "type Users { name: String }";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[
            ClientType::InProcess,
            ClientType::RustHttp,
            ClientType::Cli,
            ClientType::GoHttp,
        ]),
        actions: vec![
            AddCollection {
                sdl: sdl.into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(json!([{ "op": "remove", "path": "/Users" }])).into(),
            AddCollection {
                txn: Some(0),
                sdl: sdl.into(),
                ..Default::default()
            }
            .into(),
            TxnCommit::default().into(),
            TxnBegin::default().into(),
            GetCollections {
                txn: Some(1),
                version_id: Some(BASE.into()),
                filtered: true,
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Users",
                        "VersionID": BASE,
                        "IsActive": true,
                    }))],
                }),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 1,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_branch_ids")]
fn deleting_an_inactive_branch_restores_patch_inputs() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(json!([add_field("age")])).into(),
            patch(json!([add_field("email"), set_active(BASE, false)])).into(),
            patch(json!([{ "op": "remove", "path": format!("/{STALE_EMAIL}") }])).into(),
            patch(json!([add_field("phone"), set_active(BASE, false)])).into(),
            TxnCommit::default().into(),
            branch(REFRESHED_PHONE, false).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_branch_ids")]
fn autocommit_deleting_an_inactive_branch_restores_patch_inputs() {
    TestCase {
        id: integration_test::scenario_id!(),
        // Go gives this autocommit sequence a different version ID.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            autocommit_patch(json!([add_field("age")])).into(),
            autocommit_patch(json!([add_field("email"), set_active(BASE, false)])).into(),
            autocommit_patch(json!([{ "op": "remove", "path": format!("/{STALE_EMAIL}") }])).into(),
            autocommit_patch(json!([add_field("phone"), set_active(BASE, false)])).into(),
            branch(REFRESHED_PHONE, false).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_rename_lookup")]
fn rename_patch_keeps_the_registered_lookup_name() {
    use integration_test::actions::ListIndexes;

    let registered = |txn| ListIndexes {
        txn,
        collection: "Users".into(),
        expected_data: json!({ "indexes": [] }),
        ..Default::default()
    };
    let unregistered = |txn, error: &str| ListIndexes {
        txn,
        collection: "Actors".into(),
        expected_error: Some(error.into()),
        ..Default::default()
    };
    let missing = |name: &str| ListIndexes {
        collection: name.into(),
        expected_error: Some(format!("collection '{name}'")),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        // Go resolves the renamed collection by its new name, so only the
        // clients with Rust's registered-name lookup share this expectation.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]))
                .into(),
            patch(json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]))
            .into(),
            registered(Some(0)).into(),
            unregistered(Some(0), "collection 'Actors' not found").into(),
            TxnCommit::default().into(),
            registered(None).into(),
            unregistered(None, "collection 'Actors'").into(),
            GetCollections {
                collection_name: Some("Actors".into()),
                expected_data: json!({
                    "collections": [m::object(json!({
                        "Name": "Actors",
                        "VersionID": m::cid(),
                        "IsActive": true,
                    }))],
                }),
                common: Common {
                    capture: captures([("renamed", "/collections/0/VersionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: json!([{
                    "op": "add",
                    "path": "/Users/Fields/-",
                    "value": { "Name": "email", "Kind": 11 },
                }])
                .to_string()
                .into(),
                ..Default::default()
            }
            .into(),
            registered(None).into(),
            unregistered(None, "collection 'Actors'").into(),
            SetActiveCollectionVersion {
                version_id: BASE.into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            SetActiveCollectionVersion {
                txn: Some(1),
                version_id: Text::reference("renamed"),
                ..Default::default()
            }
            .into(),
            registered(Some(1)).into(),
            unregistered(Some(1), "collection 'Actors' not found").into(),
            TxnCommit {
                txn: 1,
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            PatchCollection {
                txn: Some(2),
                patch: json!([
                    { "op": "replace", "path": "/Users/IsPlaceholder", "value": true }
                ])
                .to_string()
                .into(),
                ..Default::default()
            }
            .into(),
            registered(Some(2)).into(),
            unregistered(Some(2), "collection 'Actors' not found").into(),
            TxnDiscard {
                txn: 2,
                ..Default::default()
            }
            .into(),
            SetActiveCollectionVersion {
                version_id: BASE.into(),
                ..Default::default()
            }
            .into(),
            // A patch keeps its parent's activity, so activate the renamed
            // version before deriving from it.
            SetActiveCollectionVersion {
                version_id: Text::reference("renamed"),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: Text::concat([
                    Text::from(r#"[{"op":"add","path":"/"#),
                    Text::reference("renamed"),
                    Text::from(r#"/Fields/-","value":{"Name":"age","Kind":11}}]"#),
                ]),
                ..Default::default()
            }
            .into(),
            registered(None).into(),
            unregistered(None, "collection 'Actors'").into(),
            DeleteCollection {
                active_only: true,
                names: vec!["Users".into()],
                ..Default::default()
            }
            .into(),
            missing("Users").into(),
            missing("Actors").into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A read-only transaction answers a renamed collection by the name it is
/// registered under, as a write transaction does: the query it runs names
/// `Users`, whose definition is `Actors`, and finds it. The definition's own
/// name has no registered key, so a query naming `Actors` is refused.
#[test]
#[mantra_macros::req_test("defra.collection_version.transaction_rename_lookup")]
fn a_read_only_transaction_answers_a_renamed_collection_by_its_registered_name() {
    TestCase {
        id: integration_test::scenario_id!(),
        // Go resolves the renamed collection by its new name, so only the
        // clients with Rust's registered-name lookup share this expectation.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            patch(json!([{ "op": "replace", "path": "/Users/IsPlaceholder", "value": true }]))
                .into(),
            patch(json!([
                { "op": "replace", "path": "/Users/Name", "value": "Actors" },
                { "op": "replace", "path": "/Users/IsPlaceholder", "value": false },
            ]))
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            TxnBegin {
                read_only: true,
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } }".into(),
                txn: Some(1),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Actors { name } }".into(),
                txn: Some(1),
                expected_error: Some(r#"Cannot query field "Actors" on type "Query"."#.into()),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 1,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
