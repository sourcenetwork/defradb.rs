//! `defra.acp.nac_collection_scope`: the backstop under the walk, and the
//! owner-positive and refusal cases it must not change.
//!
//! These sit beside #4084's `collection_scope` scenarios, which cover the
//! lifecycle, the isolation across schema and document operations, the
//! multi-collection batches, the node-wide grants, migrations and chunk
//! embeddings. What is here is what that file does not have: the owner's
//! `_version`, `_alias` order score and chunk `SIMILARITY`, a relation added
//! after a collection's first version, a join on differently named fields, and
//! an aggregate over the owner's own inline array; the stranger's relation
//! filter, relation selection, aggregate, two-hop order path and shadowed
//! `_join`, each with a walk-only `@explain` variant; a stranger's filtered
//! update that changes nothing; the refused BM25 dotted path, with the same
//! walk-only variant; and a `reader` grant on both sides of a relation, which
//! reads through it although the caller holds no node-wide grant.
//!
//! The `@explain` variants read no document, so only the walk can refuse them:
//! they tell the walk's refusal from the backstop's.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddNACActorRelationship, AddNACCollectionRelationship, AddView,
    Close, DeleteCollection, EmbeddingModel, GetCollections, PatchCollection, Request,
    SetActiveCollectionVersion, Start, TxnBegin, TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

/// Go's parity pin has no `create-collection` permission, so go-http is left
/// out, as it is from the collection scope scenarios beside this file.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn seed(identity_seed: u64) -> Common {
    Common {
        identity_seed: Some(identity_seed),
        ..Default::default()
    }
}

/// NAC on, owned by seed 1, which grants `create-collection` to seeds 2 and 3
/// so each can add its own collection.
fn nac_on_with_two_owners() -> Vec<ActionInstance<Actions>> {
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
    .into_iter()
    .chain([2u64, 3].into_iter().map(|seed_number| {
        AddNACActorRelationship {
            relation: "create-collection".into(),
            target_identity_seed: Some(seed_number),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into()
    }))
    .collect()
}

/// The two collections: `Alpha` owned by seed 2 and `Beta` owned by seed 3.
fn two_collections() -> Vec<ActionInstance<Actions>> {
    vec![
        AddCollection {
            sdl: "type Alpha { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Beta { name: String }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
    ]
}

/// A relation is a read of the collection it reaches, so a filter on a
/// related field reads that collection: an owner of `Alpha` that filters on a
/// field of another owner's `Beta` is refused naming `get-collection`, and the
/// same query without the filter is allowed.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_filter_on_another_owners_relation_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        // Each owner adds the relation on its own side.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }}
                ]
            "#
            .into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Alpha's owner cannot use the relation to test Beta's fields.
        Request {
            request: "query { Alpha(filter: {beta: {name: {_eq: \"Anna\"}}}) { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A simple explain reads no documents (it estimates nothing), so the
        // backstop never sees the relation: only the walk can refuse it.
        Request {
            request: "query @explain { Alpha(filter: {beta: {name: {_eq: \"Anna\"}}}) { name } }"
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The same collection read without the relation filter is allowed.
        Request {
            request: "query { Alpha { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "Anna" }] }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Beta's owner is refused the same way: Alpha is not its collection.
        Request {
            request: "query { Beta(filter: {alphas: {name: {_eq: \"Anna\"}}}) { name } }".into(),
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

/// A relation selection into another owner's collection is refused naming
/// `get-collection`, including when the field is named after that collection:
/// the check follows the field's kind, not its name.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_relation_selection_into_another_owners_collection_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        // Each owner adds its own side of the relation, and the field on
        // Alpha's side is named after Beta's collection.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "Beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_BetaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }}
                ]
            "#
            .into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Seed 2 owns Alpha, not Beta, so reading Beta through the field is
        // refused even though the field is called `Beta`.
        Request {
            request: "query { Alpha { name Beta { name } } }".into(),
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

/// A reader of `Alpha` and its view, with no relation on `Beta`: the
/// collections both tests query, ready for the grants each one adds.
fn a_reader_of_alpha_and_its_view() -> Vec<ActionInstance<Actions>> {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: "type Alpha { name: String beta: Beta @primary } type Beta { size: Int alphas: [Alpha] }"
                .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "size": 7 })),
            common: Common {
                capture: captures([("beta_doc", "/docID")]),
                ..seed(2)
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna", "_betaID": m::r("beta_doc") })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddView {
            query: r#"
                Alpha {
                    name
                }
            "#
            .into(),
            sdl: r#"
                type AlphaView @storage(mode: OnDemand) {
                    name: String
                }
            "#
            .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Alpha".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "AlphaView".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// A relation selected only by the names of a Blob's members is decided as the
/// relation it is, so the view beside it cannot leak the other collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_relation_read_by_the_names_of_a_blobs_members_is_refused() {
    let mut actions = a_reader_of_alpha_and_its_view();
    actions.extend(vec![
        Request {
            request: "query { Alpha { beta { size } } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { beta { size } } AlphaView { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { beta { length: size } } AlphaView { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // A simple explain reads no documents, so only the walk can refuse it.
        Request {
            request: "query @explain { Alpha { beta { size } } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // The view itself is open to the caller, so the refusals above are the
        // relation's.
        Request {
            request: "query { AlphaView { name } }".into(),
            expected_data: json!({ "AlphaView": [{ "name": "Anna" }] }),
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

/// A caller granted `reader` on both collections reads the relation by the
/// names of a Blob's members, with the view beside it answering too.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.reader_permissions")]
fn a_reader_of_both_reads_a_relation_by_the_names_of_a_blobs_members() {
    let mut actions = a_reader_of_alpha_and_its_view();
    actions.extend(vec![
        AddNACCollectionRelationship {
            collection: "Beta".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { beta { size } } }".into(),
            expected_data: json!({ "Alpha": [{ "beta": { "size": 7 } }] }),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { beta { size } } AlphaView { name } }".into(),
            expected_data: json!({
                "Alpha": [{ "beta": { "size": 7 } }],
                "AlphaView": [{ "name": "Anna" }]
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

/// The backstop's set is the walk's own decision, whichever relation allowed
/// it: a DID granted `reader` on both collections reads Alpha through its
/// relation into Beta, while a DID with no relation is refused before the
/// grants and reads nothing.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.reader_permissions")]
fn a_granted_reader_reads_through_a_relation_into_the_granted_collection() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: "type Alpha { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Beta { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Alice owns both, so she adds both sides of the relation.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: Common {
                capture: captures([("beta_doc", "/docID")]),
                ..seed(2)
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "_betaID": m::r("beta_doc"), "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Bob (3) holds no node-wide grant and no relation: both collections
        // are closed to him, the one the query starts from included.
        Request {
            request: "query { Alpha { name beta { name } } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // A `reader` relation on each is what allows him, through the
        // collection arm and not a node-wide grant, so the backstop is
        // installed under this query and must carry both collections.
        AddNACCollectionRelationship {
            collection: "Alpha".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Beta".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The relation read reaches Beta, which the walk decided as his
        // reader relation allows it: nothing is refused.
        Request {
            request: "query { Alpha { name beta { name } } }".into(),
            expected_data: json!({
                "Alpha": [{ "name": "Anna", "beta": { "name": "Anna" } }]
            }),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // The same relation allows a plain read of the related collection on
        // its own, so the set carries it for the query that starts there too.
        Request {
            request: "query { Beta { name } }".into(),
            expected_data: json!({ "Beta": [{ "name": "Anna" }] }),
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

/// An aggregate over a relation reads that relation's collection: the owner
/// of Alpha cannot count or sum another owner's Beta.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn an_aggregate_over_another_owners_relation_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        // The node's own identity adds the relation across both collections;
        // neither owner's authority covers the other's, and the aggregates
        // below are what this scenario decides. `_betaID` is the FK the join
        // looks up by the relation field's own name on the target, which the
        // aggregate counts.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1
                    }}
                ]
            "#
            .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A node-wide caller plans the same aggregate, so the plan is a plan
        // and the refusal below is the walk's.
        Request {
            request: "query { Alpha { COUNT(beta: {}) } }".into(),
            expected_data: json!({ "Alpha": [{ "COUNT": 0 }] }),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Alpha's owner cannot count Beta's documents through the relation.
        Request {
            request: "query { Alpha { COUNT(beta: {}) } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A simple explain reads no documents, so only the walk can refuse it.
        Request {
            request: "query @explain { Alpha { COUNT(beta: {}) } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { SUM(beta: {field: name}) } }".into(),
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

/// An order path two relations deep is decided on every collection it steps
/// through, not only the last: Alpha and Gamma are Alpha's owner's, Beta is
/// not, so the path is refused at Beta.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_two_hop_order_path_into_another_owners_collection_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddCollection {
            sdl: r#"
                type Gamma { name: String }
                type Delta { name: String }
            "#
            .into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Epsilon { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Alpha (seed 2) -> Gamma (seed 3) -> Epsilon (seed 2): the middle hop
        // is not the caller's and the last one is, added by the node so that
        // no owner's authority has to span the other's collections.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "gamma", "Kind": "Gamma", "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_gammaID", "Kind": 1, "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_gamma"
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "epsilon", "Kind": "Epsilon", "RelationName": "gamma_epsilon", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "_epsilonID", "Kind": 1, "RelationName": "gamma_epsilon", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Epsilon/Fields/-", "value": {
                        "Name": "gammas", "Kind": "[Gamma]", "RelationName": "gamma_epsilon"
                    }}
                ]
            "#
            .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "A" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The first hop is the owner's, the second is not, and the last is:
        // deciding only the last collection would let this through.
        Request {
            request: "query { Alpha(order: {gamma: {epsilon: {name: ASC}}}) { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A simple explain reads nothing, so only the walk can refuse it.
        Request {
            request: "query @explain { Alpha(order: {gamma: {epsilon: {name: ASC}}}) { name } }"
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // An order naming only the caller's own fields is allowed.
        Request {
            request: "query { Alpha(order: {name: ASC}) { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "A" }] }),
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

/// A `_join` names the collection it joins. A relation field of the same name
/// must not shadow it, so joining another owner's collection through such a
/// name is refused.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_join_is_not_shadowed_by_a_relation_field_of_its_name() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        // Seed 2 owns Alpha and Gamma, and names a field on Alpha after seed
        // 3's Beta, pointing at its own Gamma.
        AddCollection {
            sdl: "type Gamma { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "Beta", "Kind": "Gamma", "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_BetaID", "Kind": 1, "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_gamma"
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // `_join(collection: "Beta")` reads seed 3's Beta, not the `Beta`
        // field's Gamma.
        Request {
            request: "query { Alpha { name _join(collection: \"Beta\", on: {name: \"name\"}) { name } } }"
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A simple explain reads no documents, so it refuses through the walk
        // alone: the `_join` itself never runs.
        Request {
            request: "query @explain { Alpha { name _join(collection: \"Beta\", on: {name: \"name\"}) { name } } }"
                .into(),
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

/// BM25 scores a dotted field path in the collection it reaches, so searching
/// through a relation into another owner's collection is refused. The walk
/// follows the path, so the `@explain` variant — which reads no document — is
/// refused too.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_bm25_path_into_another_owners_collection_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }},
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "secret", "Kind": 11, "IsFullText": true
                    }}
                ]
            "#
            .into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "A" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Scoring `beta.secret` reads Beta's index.
        Request {
            request: "query { Alpha { name score: BM25(query: \"x\", fields: [\"beta.secret\"]) } }"
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A simple explain reads no documents, so it refuses through the walk
        // alone: the path is decided before the score is computed.
        Request {
            request: "query @explain { Alpha { name score: BM25(query: \"x\", fields: [\"beta.secret\"]) } }"
                .into(),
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

/// A stranger's update whose filter reaches another owner's collection is
/// refused, and the write never lands: the documents are read again and hold
/// what they held.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_strangers_filtered_update_into_another_owners_collection_changes_nothing() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }}
                ]
            "#
            .into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Seed 3 owns Beta, not Alpha: testing Beta's field to choose Alpha's
        // documents is a read of Alpha.
        Request {
            request: "mutation { update_Alpha(filter: {beta: {name: {_eq: \"Anna\"}}}, input: {name: \"changed\"}) { name } }"
                .into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Nothing was written: the owner still reads what it wrote.
        Request {
            request: "query { Alpha { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "Anna" }] }),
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

/// Another owner's set-active, collection delete and added version are refused
/// inside a transaction, naming the permission each is checked as.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn another_owners_version_and_delete_are_refused_in_a_transaction() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        GetCollections {
            collection_name: Some("Alpha".into()),
            common: Common {
                identity_seed: Some(2),
                capture: captures([("alpha_version", "/collections/0/VersionID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {"Name": "email", "Kind": 11} },
                    { "op": "replace", "path": "/Alpha/IsActive", "value": false }
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Seed 3 owns Beta and nothing on Alpha.
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("alpha_version"),
            txn: Some(0),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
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
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {"Name": "phone", "Kind": 11} }
                ]
            "#
            .into(),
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
        TxnBegin {
            common: seed(3),
            ..Default::default()
        }
        .into(),
        DeleteCollection {
            active_only: false,
            names: vec!["Alpha".into()],
            txn: Some(2),
            expected_error: Some(
                "not authorized to perform operation. Permission: patch-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        TxnDiscard {
            txn: 2,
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

/// `_version` is answered from the parent collection's own blocks, so an
/// owner selects it without any node-wide grant.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_selects_the_version_of_its_own_document() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { name version: _version { cid } } }".into(),
            expected_data: json!({
                "Alpha": [m::object(json!({
                    "name": "Anna",
                    "version": json!([{"cid": m::nonempty_string()}])
                }))]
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

/// An `order` on an `_alias` names a score the select itself computes, not a
/// field, so it steps into no collection: an owner orders by its own BM25
/// score without any node-wide grant.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_orders_by_an_alias_score() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddCollection {
            sdl: "type Gamma { name: String secret: String @fulltext }".into(),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Gamma".into(),
            doc_map: Some(json!({ "name": "Anna", "secret": "x" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // `score` is an alias, not a field: ordering by it reads Gamma alone.
        Request {
            request: "query { Gamma(order: {_alias: {score: DESC}}) { name score: BM25(query: \"x\", fields: [\"secret\"]) } }"
                .into(),
            expected_data: json!({ "Gamma": [{ "name": "Anna", "score": m::positive() }] }),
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

/// A parent's `SIMILARITY` over its own `@chunk` embedding scores the chunks
/// of the collection the walk decided, so the owner is allowed: the chunk
/// collection is read for the owner, not left outside the walk's set.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_scores_a_similarity_over_its_own_chunked_field() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        EmbeddingModel {
            expected_data: json!({ "embedded": [] }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from("type Article { title: String body: String @chunk(maxChars: 64) body_v: [Float32!] @embedding(fields: [\"body\"], "),
                Text::reference("embedding"),
                Text::from(") }"),
            ]),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({ "title": "rivers", "body": "Paragraph 0 is about rivers and nothing else." })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The embedding model answers the chunk's vector, which the owner
        // then scores through its own collection's `@chunk` field.
        EmbeddingModel {
            expected_data: json!({ "embedded": ["Paragraph 0 is about rivers and nothing else.\n"] }),
            common: Common {
                unordered: vec!["/embedded".into()],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Article(order: {_alias: {sim: DESC}}) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0]}) } }"
                .into(),
            expected_data: json!({ "Article": [{ "title": "rivers", "sim": m::positive() }] }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions,
        ..Default::default()
    }
    .execute();
}

/// A relation added to a target collection after its first version resolves
/// to the active version, as the planner resolves it. Alpha's owner owns
/// Gamma; a later patch gives Gamma a relation to another owner's Beta, so a
/// filter, a count and an order through it are refused.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_relation_added_after_the_first_version_still_resolves_active() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddCollection {
            sdl: "type Gamma { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "gamma", "Kind": "Gamma", "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_gammaID", "Kind": 1, "RelationName": "alpha_gamma", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_gamma"
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "A" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Gamma is patched again: its new version relates it to Beta, which
        // seed 3 owns. The node adds both sides so no owner spans the other's
        // collection.
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "gamma_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "gamma_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "gammas", "Kind": "[Gamma]", "RelationName": "gamma_beta"
                    }},
                    { "op": "add", "path": "/Gamma/Fields/-", "value": {"Name": "title", "Kind": 11} }
                ]
            "#
            .into(),
            common: seed(1),
            ..Default::default()
        }
        .into(),
        // Gamma's active version has `beta`; its first version does not, so a
        // walk resolving the stored version ID would miss the relation.
        Request {
            request: "query { Alpha(filter: {gamma: {beta: {name: {_eq: \"x\"}}}}) { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha(order: {gamma: {beta: {name: ASC}}}) { name } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { gamma { COUNT(beta: {}) } } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // A field the same patch adds to Gamma is Gamma's active version's, so
        // an order through it is the owner's: a walk resolving Gamma's first
        // version would not find it and would refuse on the node instead.
        Request {
            request: "query { Alpha(order: {gamma: {title: ASC}}) { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "A" }] }),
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

/// An owner's `_join` compares fields whose names differ, so neither side's
/// `on` field has to exist on the joined collection.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_joins_on_differently_named_fields() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddCollection {
            sdl: "type Gamma { title: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "A" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Gamma".into(),
            doc_map: Some(json!({ "title": "A" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // `name` is only on Alpha and `title` only on Gamma.
        Request {
            request: "query { Alpha { name _join(collection: \"Gamma\", on: {name: \"title\"}) { title } } }"
                .into(),
            expected_data: json!({
                "Alpha": [{ "name": "A", "_join": [{ "title": "A" }] }]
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

/// The same query run twice: the second answer comes from the query the node
/// remembered for its text, and still decides `get-collection` on the
/// collection, so the owner's second run is allowed.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_runs_the_same_query_twice() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "Anna" }] }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Alpha { name } }".into(),
            expected_data: json!({ "Alpha": [{ "name": "Anna" }] }),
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

/// An aggregate over the owner's own inline array reads no collection: the
/// array is a field of the collection the walk decided, not a relation to
/// step into, so the owner is allowed without a node-wide grant.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_counts_its_own_inline_array() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: "type Users { name: String favouriteIntegers: [Int!] }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({ "name": "Anna", "favouriteIntegers": [1, 2, 3] })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Users { name COUNT(favouriteIntegers: {}) } }".into(),
            expected_data: json!({ "Users": [{ "name": "Anna", "COUNT": 3 }] }),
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

/// An owner exporting through a relation into its own second collection is
/// allowed: the step's own walk decided both, and the root-only set a
/// request-level walk builds must not refuse the relation.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_exports_through_a_relation_to_its_own_collection() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: "type Alpha { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Beta { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "beta", "Kind": "Beta", "RelationName": "alpha_beta", "IsPrimary": true
                    }},
                    { "op": "add", "path": "/Alpha/Fields/-", "value": {
                        "Name": "_betaID", "Kind": 1, "RelationName": "alpha_beta", "IsPrimary": true
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"
                [
                    { "op": "add", "path": "/Beta/Fields/-", "value": {
                        "Name": "alphas", "Kind": "[Alpha]", "RelationName": "alpha_beta"
                    }}
                ]
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: Common {
                capture: captures([("beta_doc", "/docID")]),
                ..seed(2)
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "_betaID": m::r("beta_doc"), "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The step reads Alpha's relation into Beta, which the step's walk
        // decided: nothing is refused and the export runs. Alpha's FK points
        // at the Beta document, so the step reads it through the relation.
        Request {
            request: r#"query { Alpha { name @export(as: "n") beta { name } } }"#.into(),
            expected_data: json!({
                "Alpha": [{ "name": "Anna", "beta": { "name": "Anna" } }]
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

/// An owner whose export has a conditional root is allowed: the root the
/// directive made conditional is outside the root-only set, and the step's
/// own walk decided it.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.owner_permissions")]
fn the_owner_exports_a_conditional_root_of_its_own_collection() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: "type Alpha { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type Beta { name: String }".into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // `@skip(if: false)` leaves the root out of the static set while the
        // step still runs it: the step's own walk decided Beta.
        Request {
            request: r#"query { Alpha { name @export(as: "n") } Beta(filter: {name: {_eq: $n}}) @skip(if: false) { name } }"#.into(),
            expected_data: json!({
                "Alpha": [{ "name": "Anna" }],
                "Beta": [{ "name": "Anna" }]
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

/// An exporter still reaches only its own collections: a stranger's `@export`
/// through a relation into another owner's collection is refused naming
/// `get-collection`, and so is a conditional root into one.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_strangers_export_is_refused() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(two_collections());
    actions.extend(vec![
        AddDoc {
            collection: "Alpha".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Beta".into(),
            doc_map: Some(json!({ "name": "Anna" })),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        // Seed 2 owns Alpha alone: exporting its own value and reading seed
        // 3's Beta with it is refused by Beta's walk.
        Request {
            request: r#"query { Alpha { name @export(as: "n") } Beta(filter: {name: {_eq: $n}}) { name } }"#.into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // The same with the root a directive made conditional.
        Request {
            request: r#"query { Alpha { name @export(as: "n") } Beta(filter: {name: {_eq: $n}}) @skip(if: false) { name } }"#.into(),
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

/// A secondary relation's ID is not a field of the document: `Book._authorID`
/// is the reverse lookup of `Author.published @primary`, so selecting it scans
/// `Author`. A caller granted `reader` on both collections reads it, and a
/// stranger is refused naming `get-collection` before any row is read.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.isolation")]
fn a_secondary_relation_id_reads_the_collection_it_reaches() {
    let mut actions = nac_on_with_two_owners();
    actions.extend(vec![
        AddCollection {
            sdl: r#"
                type Book { name: String author: Author }
                type Author { name: String published: Book @primary }
            "#
            .into(),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({ "name": "Painted House" })),
            common: Common {
                capture: captures([("book", "/docID")]),
                ..seed(2)
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "John Grisham", "_publishedID": m::r("book") })),
            common: Common {
                capture: captures([("author", "/docID")]),
                ..seed(2)
            },
            ..Default::default()
        }
        .into(),
        // Bob (3) holds nothing: the relation's collection is closed to him,
        // and the walk refuses before the reverse lookup runs.
        Request {
            request: "query { Book { name _authorID } }".into(),
            expected_error: Some(
                "not authorized to perform operation. Permission: get-collection".into(),
            ),
            common: seed(3),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Book".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        AddNACCollectionRelationship {
            collection: "Author".into(),
            relation: "reader".into(),
            target_identity_seed: Some(3),
            expected_data: json!({ "existedAlready": false }),
            common: seed(2),
            ..Default::default()
        }
        .into(),
        // Both collections are granted, so the reverse lookup into Author is
        // inside the walk's set and the ID is returned.
        Request {
            request: "query { Book { name _authorID } }".into(),
            expected_data: json!({
                "Book": [{ "name": "Painted House", "_authorID": m::r("author") }]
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
