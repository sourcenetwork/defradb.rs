//! `defra.acp.nac_collection_scope`: collection creation, owner permissions,
//! cross-collection isolation, multi-collection batches, and node-wide grants.
//!
//! Collection `reader` grants (no HTTP/CLI endpoint until #3884) and the
//! direct storage-level checks for `owner` tuples and `EdgeSnapshot`
//! short-circuiting are asserted at the db level in
//! `crates/database/db/tests/nac/collection_owner.rs` and
//! `crates/database/db/tests/nac/collection_scope.rs`.

use integration_test::actions::shared::{IndexField, IndexSpec, Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddNACActorRelationship, Close, ConfigureMigration,
    DeleteCollection, DeleteEncryptedIndex, DeleteIndex, DeleteNACActorRelationship,
    EmbeddingModel, GetCollections, HttpAuth, ListEncryptedIndexes, ListIndexes, NewEncryptedIndex,
    NewIndex, PatchCollection, Request, Start, Truncate, TxnBegin, TxnCommit, TxnDiscard,
    EMBEDDING_CAPTURE, MODEL_CAPTURE,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

use crate::chunk::embed_support::vectors_written_as;

/// Go's parity pin has no `create-collection` permission, so Go answers
/// `relation not in resource` at the grant: go-http is left out, and these
/// tests are not listed as divergences, since a skipped go-http run reports no
/// Go answer to diverge from. The CLI forwards the harness identity with
/// `--identity`, so it runs them beside in-process and rust-http.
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
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]
}

/// A DID holding only `create-collection` adds a collection, and a DID
/// holding neither `create-collection` nor `patch-collection` is refused with
/// the unchanged `patch-collection` text.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn create_collection_alone_lets_its_holder_add_and_neither_is_refused_as_patch() {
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
            sdl: "type OnlyCreate { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type NoGrant { name: String }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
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

/// A DID holding `patch-collection` alone still adds a collection, the
/// compatibility arm of the same clause, and a keep-same add finds it again.
/// The owner tuple the add records is asserted at the db level
/// (`crates/database/db/tests/nac/collection_owner.rs`).
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_patch_collection_holder_still_adds_and_adds_again_if_missing() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "patch-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type PatchHolder { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A keep-same add by the same DID finds its collection and succeeds.
        AddCollection {
            sdl: "type PatchHolder { name: String }".into(),
            if_missing: true,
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

/// An explicit transaction decides the add's permission in that transaction:
/// a DID holding only `create-collection` adds one, and the transaction
/// commits; a DID holding neither is refused and commits nothing.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn an_explicit_transaction_add_checks_create_collection_in_its_transaction() {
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
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type InTxn { name: String }".into(),
            txn: Some(0),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A DID holding neither, in an explicit transaction, is refused and
        // commits nothing.
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type RefusedInTxn { name: String }".into(),
            txn: Some(1),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 1,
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

/// A delete in an explicit transaction takes the collection when the
/// transaction commits: the same SDL then adds again. The rust-http harness
/// has no in-transaction delete (the HTTP API deletes outside the transaction
/// a request names, `defra.txn.definitions.nac-snapshot`), so this runs
/// in-process and through the CLI.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.delete")]
fn an_explicit_transaction_deletes_a_collection_and_commits() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddCollection {
            sdl: "type DeletedInTxn { name: String }".into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(1),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            active_only: false,
            names: vec!["DeletedInTxn".into()],
            txn: Some(0),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type DeletedInTxn { name: String }".into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

/// The wildcard holds `create-collection` only once it is granted, and then an
/// anonymous caller may add a collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_wildcard_grant_lets_an_anonymous_caller_add() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddCollection {
            sdl: "type Anonymous { name: String }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_actor: Some("*".into()),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Anonymous { name: String }".into(),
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

/// Revoking a creator's node `admin` relation takes the `owner` relation it
/// holds on its collection in the same write, so nothing of the collection
/// access it had survives the revoke.
///
/// The tuple-level interleaving is covered by
/// `crates/engine/acp/tests/integration/admin_revoke_atomic.rs` and the
/// `MC_CollectionOwnership_Red_SplitAdminRevoke` config.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_vs_admin")]
fn revoking_an_admins_relation_removes_the_ownership_it_held() {
    let mut actions = nac_on();
    actions.extend(vec![
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Revoked { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "recordFound": true }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // The revoked DID holds nothing node-wide now, and if the ownership
        // had survived the revoke this read would be allowed instead.
        GetCollections {
            collection_name: Some("Revoked".into()),
            get_inactive: Some(false),
            filtered: true,
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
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

/// An identity holding ONLY `create-collection` creates a collection and
/// performs every collection-scoped schema and document operation on its own
/// collection (queries, mutations, indexes, encrypted indexes, patch,
/// truncate, explicit transactions, and delete).
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn create_collection_owner_runs_full_lifecycle_on_own_collection() {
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
            sdl: "type AliceBook { title: String, pages: Int }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("AliceBook".into()),
            filtered: true,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_AliceBook(input: {title: "Dune", pages: 412}) { title pages } }"#.into(),
            expected_data: json!({
                "create_AliceBook": [{ "title": "Dune", "pages": 412 }]
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ AliceBook { title pages } }".into(),
            expected_data: json!({
                "AliceBook": [{ "title": "Dune", "pages": 412 }]
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { update_AliceBook(filter: {title: {_eq: "Dune"}}, input: {pages: 500}) { title pages } }"#.into(),
            expected_data: json!({
                "update_AliceBook": [{ "title": "Dune", "pages": 500 }]
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        NewIndex {
            collection: "AliceBook".into(),
            index: IndexSpec {
                name: "by_title".into(),
                fields: vec![IndexField {
                    name: "title".into(),
                    descending: false,
                }],
                unique: false,
                ..Default::default()
            },
            common: seed(2),
            ..Default::default()
        }
        .into(),
        ListIndexes {
            collection: "AliceBook".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteIndex {
            collection: "AliceBook".into(),
            index_name: "by_title".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        NewEncryptedIndex {
            collection: "AliceBook".into(),
            field_name: "title".into(),
            index_type: "".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        ListEncryptedIndexes {
            collection: "AliceBook".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteEncryptedIndex {
            collection: "AliceBook".into(),
            field_name: "title".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/AliceBook/Fields/-","value":{"Name":"isbn","Kind":11}}]"#
                .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnBegin {
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_AliceBook(input: {title: "Foundation", pages: 255}) { title } }"#.into(),
            expected_data: json!({
                "create_AliceBook": [{ "title": "Foundation" }]
            }),
            txn: Some(0),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ AliceBook(order: {title: ASC}) { title } }".into(),
            expected_data: json!({
                "AliceBook": [{ "title": "Dune" }, { "title": "Foundation" }]
            }),
            txn: Some(0),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        TxnCommit {
            txn: 0,
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { delete_AliceBook(filter: {title: {_eq: "Foundation"}}) { title } }"#.into(),
            expected_data: json!({
                "delete_AliceBook": [{ "title": "Foundation" }]
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Truncate {
            collection: "AliceBook".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["AliceBook".into()],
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

/// Two `create-collection`-only owners are isolated from each other across
/// schema ops, document reads/writes, relation filters, joins, and explicit
/// transactions.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn another_owner_is_refused_on_other_collections() {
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
            relation: "create-collection".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Seed 2 owns BobSecret; seed 3 owns AliceNotes.
        AddCollection {
            sdl: "type BobSecret { secret: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_BobSecret(input: {secret: "top-secret"}) { secret } }"#
                .into(),
            expected_data: json!({ "create_BobSecret": [{ "secret": "top-secret" }] }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        NewIndex {
            collection: "BobSecret".into(),
            index: IndexSpec {
                name: "bob_idx".into(),
                fields: vec![IndexField {
                    name: "secret".into(),
                    descending: false,
                }],
                unique: false,
                ..Default::default()
            },
            common: seed(2),
            ..Default::default()
        }
        .into(),
        NewEncryptedIndex {
            collection: "BobSecret".into(),
            field_name: "secret".into(),
            index_type: "".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type AliceNotes { title: String }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Seed 3 is refused on every BobSecret operation.
        GetCollections {
            collection_name: Some("BobSecret".into()),
            filtered: true,
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ BobSecret { secret } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"{ AliceNotes { title _join(collection: "BobSecret", on: {title: "secret"}) { secret } } }"#.into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_BobSecret(input: {secret: "x"}) { secret } }"#.into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { delete_BobSecret(filter: {secret: {_eq: "top-secret"}}) { secret } }"#.into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/BobSecret/Fields/-","value":{"Name":"leak","Kind":11}}]"#
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        NewIndex {
            collection: "BobSecret".into(),
            index: IndexSpec {
                name: "bad_idx".into(),
                fields: vec![IndexField {
                    name: "secret".into(),
                    descending: false,
                }],
                unique: false,
                ..Default::default()
            },
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        ListIndexes {
            collection: "BobSecret".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        DeleteIndex {
            collection: "BobSecret".into(),
            index_name: "bob_idx".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        ListEncryptedIndexes {
            collection: "BobSecret".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        DeleteEncryptedIndex {
            collection: "BobSecret".into(),
            field_name: "secret".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Truncate {
            collection: "BobSecret".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            names: vec!["BobSecret".into()],
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Explicit transaction also refuses Seed 3 on BobSecret.
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ BobSecret { secret } }".into(),
            txn: Some(0),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_BobSecret(input: {secret: "tx"}) { secret } }"#.into(),
            txn: Some(0),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 0,
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Seed 3 still owns AliceNotes and operates on it cleanly.
        Request {
            request: r#"mutation { create_AliceNotes(input: {title: "ok"}) { title } }"#.into(),
            expected_data: json!({ "create_AliceNotes": [{ "title": "ok" }] }),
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

/// Multi-collection patches and deletes authorize every touched collection
/// before mutating any of them.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.batches")]
fn multi_collection_patch_and_delete_refuse_mixed_ownership() {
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
            relation: "create-collection".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type ColA { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type ColB { name: String }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Mixed patch touching ColA (owned) and ColB (not owned) -> refused, ColA unchanged.
        PatchCollection {
            patch: r#"[{"op":"add","path":"/ColA/Fields/-","value":{"Name":"extraA","Kind":11}},{"op":"add","path":"/ColB/Fields/-","value":{"Name":"extraB","Kind":11}}]"#.into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Mixed batch delete -> refused, neither collection deleted.
        DeleteCollection {
            names: vec!["ColA".into(), "ColB".into()],
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Both collections remain intact.
        Request {
            request: r#"mutation { create_ColA(input: {name: "still-here"}) { name } }"#.into(),
            expected_data: json!({ "create_ColA": [{ "name": "still-here" }] }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_ColB(input: {name: "still-here"}) { name } }"#.into(),
            expected_data: json!({ "create_ColB": [{ "name": "still-here" }] }),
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

/// Node-wide grants still authorize access across collections owned by other
/// identities, and revoking them takes effect immediately.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.node_grant")]
fn node_wide_grants_cover_owned_collections_and_revoke_cleanly() {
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
            sdl: "type OwnedByTwo { title: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Seed 3 initially refused.
        Request {
            request: "{ OwnedByTwo { title } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Grant node-wide get-collection + update-document to Seed 3.
        AddNACActorRelationship {
            relation: "get-collection".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "update-document".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_OwnedByTwo(input: {title: "node-granted"}) { title } }"#
                .into(),
            expected_data: json!({ "create_OwnedByTwo": [{ "title": "node-granted" }] }),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ OwnedByTwo { title } }".into(),
            expected_data: json!({ "OwnedByTwo": [{ "title": "node-granted" }] }),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Revoke update-document -> writes refused, reads still work.
        DeleteNACActorRelationship {
            relation: "update-document".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "recordFound": true }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { create_OwnedByTwo(input: {title: "after-revoke"}) { title } }"#
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: update-document".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ OwnedByTwo { title } }".into(),
            expected_data: json!({ "OwnedByTwo": [{ "title": "node-granted" }] }),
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

/// `set-migration` requires ownership of both source and destination
/// collections (or node-wide `set-migration` for any unowned side): an owner of
/// `ColA` may migrate between versions of `ColA`, is refused with
/// `set-migration` when pointing a migration at another owner's `ColB`, and
/// `ColB`'s version keeps `PreviousVersion: null` after the refusal.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.set_migration")]
fn set_migration_requires_ownership_of_both_source_and_destination() {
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
            relation: "create-collection".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Identity A (seed 2) adds ColA and captures v1, then patches to v2.
        AddCollection {
            sdl: "type ColA { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("ColA".into()),
            filtered: true,
            common: Common {
                identity_seed: Some(2),
                capture: captures([("a_v1", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{"op":"add","path":"/ColA/Fields/-","value":{"Name":"note","Kind":11}}]"#
                .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("ColA".into()),
            filtered: true,
            common: Common {
                identity_seed: Some(2),
                capture: captures([("a_v2", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // Identity B (seed 3) adds ColB and captures b_v1.
        AddCollection {
            sdl: "type ColB { title: String }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("ColB".into()),
            filtered: true,
            common: Common {
                identity_seed: Some(3),
                capture: captures([("b_v1", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // Identity A sets a migration from ColA v1 -> ColA v2 -> succeeds.
        ConfigureMigration {
            source_version_id: Text::reference("a_v1"),
            destination_version_id: Text::reference("a_v2"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "note", "value": "migrated" }),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Identity A tries to point a migration at Identity B's ColB -> refused.
        ConfigureMigration {
            source_version_id: Text::reference("a_v1"),
            destination_version_id: Text::reference("b_v1"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "title", "value": "hijack" }),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            expected_error: Some(
                "not authorized to perform operation. Permission: set-migration".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // ColB's version shows no new previous_version after the refusal.
        GetCollections {
            collection_name: Some("ColB".into()),
            filtered: true,
            expected_data: json!({
                "collections": [
                    m::object(json!({
                        "Name": "ColB",
                        "PreviousVersion": null,
                    })),
                ],
            }),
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

/// A collection owner holding only `create-collection` can switch the embedding
/// configuration of its own `@chunk` collection (re-embedding existing chunks),
/// while another identity holding only `create-collection` is refused with
/// `patch-collection` and leaves the existing chunk vectors intact.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn owner_switches_own_chunk_embedding_and_non_owner_is_refused() {
    const CHUNKS: &str = "Article__body_chunk";
    let switch_patch = |suffix: &str| {
        let prefix = format!(
            r#"[
                {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Provider","value":"ollama"}},
                {{"op":"replace","path":"/{CHUNKS}/Indexes/1/KindDescription/Dimensions","value":2}},
                {{"op":"replace","path":"/{CHUNKS}/VectorEmbeddings/0/Model","value":""#
        );
        Text::concat([
            Text::from(prefix),
            Text::reference(MODEL_CAPTURE),
            Text::from(format!(r#"{suffix}"}}]"#)),
        ])
    };

    let mut actions = nac_on();
    actions.extend(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(2),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Identity A (seed 2) creates a @chunk collection with an embedding.
        AddCollection {
            sdl: Text::concat([
                Text::from(
                    r#"type Article {
                        title: String
                        body: String @chunk(maxChars: 64)
                        body_v: [Float32!] @embedding(fields: ["body"], "#,
                ),
                Text::reference(EMBEDDING_CAPTURE),
                Text::from(
                    r#") @index(vector: {dimensions: 3})
                    }"#,
                ),
            ]),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Seed a document so switching re-embeds a live chunk.
        Request {
            request: r#"mutation { create_Article(input: {title: "t", body: "Paragraph 0 is about rivers and nothing else."}) { title } }"#
                .into(),
            expected_data: json!({
                "create_Article": [{ "title": "t" }],
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        vectors_written_as(Some(1), None).into(),
        // Identity B (seed 3, holding only `create-collection`) tries to switch
        // Identity A's chunk embedding -> refused naming `patch-collection`.
        PatchCollection {
            patch: switch_patch("-hijack"),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Refusal left Identity A's 3-dim OpenAI chunk vector untouched.
        Request {
            request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "text": "Paragraph 0 is about rivers and nothing else.",
                    "body_v": [1.0, 0.0, 0.0],
                }],
            }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Identity A (owner, holding only `create-collection`) switches its own
        // chunk collection embedding -> succeeds and re-embeds into 2-dim Ollama.
        PatchCollection {
            patch: switch_patch("-replacement"),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: format!("query {{ {CHUNKS} {{ text body_v }} }}").into(),
            expected_data: json!({
                CHUNKS: [{
                    "text": "Paragraph 0 is about rivers and nothing else.",
                    "body_v": [1.0, 0.0],
                }],
            }),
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

/// A document ID in the path of `GET /collections/{name}/document/{id}` is
/// quoted text, whatever it holds: an ID written to add another owner's
/// collection to the read gets nothing of it, while the owner reads its own
/// document through the same route.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_document_id_in_a_rest_read_adds_no_collection_to_it() {
    let grant = |target: u64| -> ActionInstance<Actions> {
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(target),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into()
    };
    let add =
        |collection: &str, title: &str, as_seed: u64, name: &str| -> ActionInstance<Actions> {
            AddDoc {
                collection: collection.into(),
                doc_map: Some(json!({ "title": title })),
                common: Common {
                    capture: captures([(name, "/docID")]),
                    ..seed(as_seed)
                },
                ..Default::default()
            }
            .into()
        };
    let read = |id: Text, expected: serde_json::Value| -> ActionInstance<Actions> {
        HttpAuth {
            get: Some(Text::concat([
                Text::from("/api/v0/collections/Notes/document/"),
                id,
            ])),
            expected_data: expected,
            common: seed(2),
            ..Default::default()
        }
        .into()
    };
    let mut actions = nac_on();
    actions.extend([
        grant(2),
        grant(3),
        // Seed 2 owns Notes and seed 3 owns Secrets.
        AddCollection {
            sdl: "type Notes { title: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Secrets { title: String }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        add("Notes", "mine", 2, "notes"),
        add("Secrets", "not seed 2's", 3, "secret"),
        read(
            Text::reference("notes"),
            json!({ "status": 200, "body": m::object(json!({ "title": "mine" })) }),
        ),
        // `x") @skip(if: true) { _docID } Notes: Secrets(docID: "<secret>`,
        // percent-encoded as a client sends it.
        read(
            Text::concat([
                Text::from(
                    "x%22%29%20%40skip%28if%3A%20true%29%20%7B%20_docID%20%7D%20\
                     Notes%3A%20Secrets%28docID%3A%20%22",
                ),
                Text::reference("secret"),
            ]),
            m::object(json!({ "status": 404 })),
        ),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}
