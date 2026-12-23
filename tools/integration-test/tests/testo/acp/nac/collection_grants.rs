//! `defra.acp.nac_collection_scope.grants`,
//! `defra.acp.nac_collection_scope.revoke` and
//! `defra.acp.nac_collection_scope.unreadable`: a collection's owner or a node
//! admin grants and revokes `reader` on that collection over the embedded
//! client, HTTP (`POST/DELETE /api/v0/acp/collection/relationship`) and the
//! CLI (`defradb client acp collection relationship add|delete`).

mod replacement;

use integration_test::actions::{
    Actions, AddCollection, AddNACActorRelationship, AddNACCollectionRelationship, Close,
    CorruptCollectionDefinition, DeleteNACCollectionRelationship, DisableNAC, PatchCollection,
    ReEnableNAC, Request, Start, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

/// Go's parity pin has no `collection` NAC resource or collection relationship
/// route, so go-http is excluded; in-process, rust-http and the CLI all run
/// these scenarios.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

fn nac_on() -> Vec<ActionInstance<Actions>> {
    vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(0),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]
}

/// A collection's owner and a node admin (including on an ownerless
/// collection) grant and revoke `reader`; a reader of the collection and a
/// non-admin holding node-wide `add-nac-relation`/`delete-nac-relation` gain
/// nothing on a collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn owner_and_admin_grant_and_revoke_collection_reader() {
    let mut actions = nac_on();
    actions.extend(vec![
        // Grant Alice (2) only `create-collection`.
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Alice creates `Notes` and becomes its owner.
        AddCollection {
            sdl: "type Notes { body: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Alice grants `reader` on `Notes` to Bob (3).
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Re-granting reports `existedAlready: true`.
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Bob (a reader, not owner or admin) cannot grant `reader` on `Notes`.
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(4),
            expected_error: Some(
                "not authorized to perform operation. Permission: add-nac-relation".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Carol (4) holds node-wide `add-nac-relation` and
        // `delete-nac-relation`, NOT `admin`: gains nothing on `Notes`.
        AddNACActorRelationship {
            relation: "add-nac-relation".into(),
            target_identity_seed: Some(4),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "delete-nac-relation".into(),
            target_identity_seed: Some(4),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(4),
            expected_error: Some(
                "not authorized to perform operation. Permission: add-nac-relation".into(),
            ),
            common: seed(4),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some(
                "not authorized to perform operation. Permission: delete-nac-relation".into(),
            ),
            common: seed(4),
            ..Default::default()
        }
        .into(),
        // Alice revokes Bob's `reader` (`recordFound: true`), second revoke
        // finds nothing (`recordFound: false`).
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The node's own identity creates an ownerless collection (no `owner`
        // tuple recorded), and a node admin (1) grants and revokes `reader` on it.
        AddCollection {
            sdl: "type SystemLog { line: String }".into(),
            common: Common {
                identity_node: Some("db".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "SystemLog".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "SystemLog".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Promoting Carol (4) to node `admin` lets her grant and revoke
        // `reader` on Alice's collection `Notes`.
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(4),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(4),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(4),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// Invalid relations (`owner`, `writer`, `manager`), wildcard/non-DID targets
/// (on grant and revoke alike), empty targets, empty collection names, and
/// missing collections are refused in the documented order without leaking
/// existence to unauthorized callers.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn collection_relationship_refuses_owner_wildcard_invalid_and_missing() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Private { body: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Owner cannot grant or revoke `owner`.
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "owner".into(),
            target_identity_seed: Some(3),
            expected_error: Some("relation not in resource".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Private".into(),
            relation: "owner".into(),
            target_identity_seed: Some(2),
            expected_error: Some("relation not in resource".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Dropped relations `writer` and `manager` are refused.
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "writer".into(),
            target_identity_seed: Some(3),
            expected_error: Some("relation not in resource".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "manager".into(),
            target_identity_seed: Some(3),
            expected_error: Some("relation not in resource".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Wildcard `*` and non-DID targets are refused on grant and revoke alike.
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "reader".into(),
            target_actor: Some("*".into()),
            expected_error: Some("actor must be a valid did".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Private".into(),
            relation: "reader".into(),
            target_actor: Some("*".into()),
            expected_error: Some("actor must be a valid did".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Private".into(),
            relation: "reader".into(),
            target_actor: Some("not-a-did".into()),
            expected_error: Some("actor must be a valid did".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A `did:key:` whose key portion is only whitespace is not a target any
        // key answers for, on grant and revoke alike.
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "reader".into(),
            target_actor: Some("did:key: ".into()),
            expected_error: Some("actor must be a valid did".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Private".into(),
            relation: "reader".into(),
            target_actor: Some("did:key: ".into()),
            expected_error: Some("actor must be a valid did".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Empty target actor is refused before relation check.
        AddNACCollectionRelationship {
            collection: "Private".into(),
            relation: "owner".into(),
            target_actor: Some("".into()),
            expected_error: Some("acp relationship target actor must not be empty".into()),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Node admin gets empty-collection and missing-collection refusals.
        AddNACCollectionRelationship {
            collection: "".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some("collection name can't be empty".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Missing".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some("collection 'Missing' not found".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Stranger gets `not authorized` on a missing collection (no existence leak).
        AddNACCollectionRelationship {
            collection: "Missing".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some(
                "not authorized to perform operation. Permission: add-nac-relation".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// Collection relationships are refused when NAC is not configured or
/// temporarily disabled, and work again once NAC is re-enabled.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.revoke")]
fn collection_relationship_refused_when_nac_not_configured_or_disabled() {
    let mut actions: Vec<ActionInstance<Actions>> = vec![
        // Before NAC is configured on the default started node.
        AddNACCollectionRelationship {
            collection: "Any".into(),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_error: Some("node acp is not configured".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ];
    actions.extend(nac_on());
    actions.extend(vec![
        AddCollection {
            sdl: "type ToggleTest { body: String }".into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "ToggleTest".into(),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DisableNAC {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "ToggleTest".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some("operation requires ACP, but ACP not available".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "ToggleTest".into(),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_error: Some("operation requires ACP, but ACP not available".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        ReEnableNAC {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "ToggleTest".into(),
            relation: "reader".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// Collection relationship grants and revokes stage inside an explicit
/// transaction (`x-defradb-tx` / `client --tx <id>`): they observe collections
/// and ownership created earlier in the same transaction, disappear when the
/// transaction is discarded, and land atomically when it commits.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.grants")]
fn collection_relationship_stages_in_explicit_transaction() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Txn 0: add a collection and grant `reader` inside the same txn, then discard.
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type StagedDiscard { body: String }".into(),
            txn: Some(0),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "StagedDiscard".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn: Some(0),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "StagedDiscard".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_error: Some("collection 'StagedDiscard' not found".into()),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Txn 1: add a collection and grant `reader` inside the same txn, then commit.
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type StagedCommit { body: String }".into(),
            txn: Some(1),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn: Some(1),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 1,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The staged grant is now durable.
        AddNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Txn 2: revoke inside an explicit txn and discard — the grant stays intact.
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 2,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Autocommit revoke still finds the tuple (discarded revoke did not commit).
        DeleteNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Txn 3: grant and then revoke in the same txn, then commit — absent afterwards.
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 3,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "StagedCommit".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// A revoked reader's next request is denied. The grant lets Bob read `Notes`
/// through the collection check this PR adds; the revoke takes the relation
/// away, and Bob's next read is decided on his node-wide grants alone, so it
/// is refused with `get-collection`. This is the `revoke` requirement's
/// "once the revoke returns, the revoked relation no longer grants access"
/// (`reqs/defra/acp.md`), which is only reachable once reads consult the
/// collection's relations.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.revoke")]
fn a_revoked_reader_cannot_read_the_collection_on_its_next_request() {
    let mut actions = nac_on();
    actions.extend(vec![
        // Alice (2) may create a collection and becomes `Notes`'s owner.
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Notes { body: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Bob (3) holds nothing: he cannot even reach `Notes`'s schema.
        Request {
            request: "query { Notes { body } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Alice grants him `reader` on `Notes`; the read now succeeds.
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Notes { body } }".into(),
            expected_data: json!({ "Notes": [] }),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Alice revokes it. Bob's next request is denied again, in the same
        // process and with no restart, so the revoke applied to the next
        // decision rather than at the next boundary.
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Notes { body } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

const ADD_REFUSED: &str = "not authorized to perform operation. Permission: add-nac-relation";
const DELETE_REFUSED: &str = "not authorized to perform operation. Permission: delete-nac-relation";
/// The read error the owner and a node admin hear, with the JSON decode reason
/// for the `{not-json` bytes `CorruptCollectionDefinition` writes.
const NOTES_UNREADABLE: &str =
    "failed to deserialize schema for collection 'Notes': key must be a string at line 1 column 2";

/// `Notes`, owned by Alice (2), patched once so its active version is no
/// longer its first, with Bob (3) its reader, and then its stored definition
/// corrupted.
fn unreadable_notes() -> Vec<ActionInstance<Actions>> {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "patch-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Notes { body: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{ "op": "add", "path": "/Notes/Fields/-", "value": {"Name": "title", "Kind": 11} }]"#
                .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        CorruptCollectionDefinition {
            collection: "Notes".into(),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// A grant (`add`) of `reader` on `collection` to Carol (4), or a revoke of
/// Bob's (3) `reader`, asked by `caller` (anonymous when `None`), in explicit
/// transaction `txn` when given, that must fail with `error`.
fn refused(
    add: bool,
    caller: Option<u64>,
    collection: &str,
    txn: Option<usize>,
    error: &str,
) -> ActionInstance<Actions> {
    let common = Common {
        identity_seed: caller,
        ..Default::default()
    };
    match add {
        true => AddNACCollectionRelationship {
            collection: collection.into(),
            relation: "reader".into(),
            target_identity_seed: Some(4),
            txn,
            expected_error: Some(error.into()),
            common,
            ..Default::default()
        }
        .into(),
        false => DeleteNACCollectionRelationship {
            collection: collection.into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn,
            expected_error: Some(error.into()),
            common,
            ..Default::default()
        }
        .into(),
    }
}

/// As [`refused`], for a caller that may not learn whether `collection`
/// exists: the whole error text, as the client reports it, must contain the
/// plain refusal and be the very text this caller got for every other
/// collection it asked the same way, so nothing an unreadable collection
/// adds (its read error, for one) can ride along with the refusal.
fn refused_alike(
    add: bool,
    caller: Option<u64>,
    collection: &str,
    txn: Option<usize>,
) -> ActionInstance<Actions> {
    let (error, verb) = match add {
        true => (ADD_REFUSED, "add"),
        false => (DELETE_REFUSED, "delete"),
    };
    let expected_data = json!({
        "result": null,
        "error": m::all(json!([
            m::substring(error),
            m::same(&format!("refusal/{caller:?}/{verb}/{txn:?}")),
        ])),
    });
    let common = Common {
        identity_seed: caller,
        envelope: true,
        ..Default::default()
    };
    match add {
        true => AddNACCollectionRelationship {
            collection: collection.into(),
            relation: "reader".into(),
            target_identity_seed: Some(4),
            txn,
            expected_data,
            common,
            ..Default::default()
        }
        .into(),
        false => DeleteNACCollectionRelationship {
            collection: collection.into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            txn,
            expected_data,
            common,
            ..Default::default()
        }
        .into(),
    }
}

/// The owner asks for `owner` on the unreadable `Notes`: the call's input
/// checks still come before the collection, so the owner hears them first.
fn owner_input_checked_first(txn: Option<usize>) -> ActionInstance<Actions> {
    AddNACCollectionRelationship {
        collection: "Notes".into(),
        relation: "owner".into(),
        target_identity_seed: Some(4),
        txn,
        expected_error: Some("relation not in resource".into()),
        common: seed(2),
        ..Default::default()
    }
    .into()
}

/// Restores `Notes`'s definition; its owner's grant to Carol (4) is new and
/// its revoke of Bob (3) finds his `reader`, so no refused call before them
/// granted or revoked anything.
fn nothing_was_changed() -> Vec<ActionInstance<Actions>> {
    vec![
        CorruptCollectionDefinition {
            collection: "Notes".into(),
            restore: true,
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(4),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACCollectionRelationship {
            collection: "Notes".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
    ]
}

/// A collection whose stored definition no longer decodes: a caller that
/// does not own it (its reader Bob, Dave who holds nothing on it, or an
/// anonymous caller) is refused exactly as for a collection that does not
/// exist, while its owner, recognised without the definition, and a node
/// admin hear the decode error after the input checks; the owner of a
/// missing collection is refused as before, and no refused call grants or
/// revokes anything.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn an_unreadable_collection_is_named_to_its_owner_alone() {
    let mut actions = unreadable_notes();
    for collection in ["Notes", "Missing"] {
        for caller in [Some(3), Some(5), None] {
            actions.push(refused_alike(true, caller, collection, None));
            actions.push(refused_alike(false, caller, collection, None));
        }
    }
    actions.extend([
        refused(true, Some(2), "Missing", None, ADD_REFUSED),
        refused(false, Some(2), "Missing", None, DELETE_REFUSED),
        owner_input_checked_first(None),
        refused(true, Some(2), "Notes", None, NOTES_UNREADABLE),
        refused(false, Some(2), "Notes", None, NOTES_UNREADABLE),
        refused(true, Some(1), "Notes", None, NOTES_UNREADABLE),
        refused(false, Some(1), "Notes", None, NOTES_UNREADABLE),
    ]);
    actions.extend(nothing_was_changed());
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}

/// The same answers inside explicit transactions (`x-defradb-tx` /
/// `client --tx <id>`), which commit nothing the refused calls asked for.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.unreadable")]
fn an_unreadable_collection_is_named_to_its_owner_alone_in_a_transaction() {
    let mut actions = unreadable_notes();
    actions.push(
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
    );
    for collection in ["Notes", "Missing"] {
        actions.push(refused_alike(true, Some(3), collection, Some(0)));
        actions.push(refused_alike(false, Some(3), collection, Some(0)));
    }
    actions.extend([
        TxnCommit {
            txn: 0,
            common: seed(3),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        refused(true, Some(2), "Missing", Some(1), ADD_REFUSED),
        refused(false, Some(2), "Missing", Some(1), DELETE_REFUSED),
        owner_input_checked_first(Some(1)),
        refused(true, Some(2), "Notes", Some(1), NOTES_UNREADABLE),
        refused(false, Some(2), "Notes", Some(1), NOTES_UNREADABLE),
        TxnCommit {
            txn: 1,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        refused(true, Some(1), "Notes", Some(2), NOTES_UNREADABLE),
        refused(false, Some(1), "Notes", Some(2), NOTES_UNREADABLE),
        TxnCommit {
            txn: 2,
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(nothing_was_changed());
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions,
        ..Default::default()
    }
    .execute();
}
