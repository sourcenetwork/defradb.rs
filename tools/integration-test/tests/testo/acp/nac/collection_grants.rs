//! `defra.acp.nac_collection_scope.grants` and
//! `defra.acp.nac_collection_scope.revoke`: a collection's owner or a node
//! admin grants and revokes `reader` on that collection over the embedded
//! client, HTTP (`POST/DELETE /api/v0/acp/collection/relationship`) and the
//! CLI (`defradb client acp collection relationship add|delete`).

use integration_test::actions::{
    Actions, AddCollection, AddNACActorRelationship, AddNACCollectionRelationship, Close,
    DeleteNACCollectionRelationship, DisableNAC, ReEnableNAC, Request, Start, TxnBegin, TxnCommit,
    TxnDiscard,
};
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
