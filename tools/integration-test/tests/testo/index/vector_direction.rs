use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{
    AddCollection, AddNACActorRelationship, Close, ListIndexes, NewIndex, Start, TxnBegin,
    TxnDiscard,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const CLIENTS: &[ClientType] = &[
    ClientType::InProcess,
    ClientType::RustHttp,
    ClientType::GoHttp,
    ClientType::Cli,
];

fn collection() -> AddCollection {
    AddCollection {
        sdl: "type User { name: String embedding: [Float32!] }".into(),
        ..Default::default()
    }
}

fn descending_vector_index(txn: Option<usize>) -> NewIndex {
    NewIndex {
        collection: "User".into(),
        index: IndexSpec {
            name: "by_embedding".into(),
            unique: false,
            fields: vec![IndexField {
                name: "embedding".into(),
                descending: true,
            }],
            vector: Some(json!({ "Dimensions": 3, "Metric": "COSINE" })),
            ..Default::default()
        },
        txn,
        expected_error: Some("vector index cannot have a direction. Field: embedding".into()),
        ..Default::default()
    }
}

fn no_indexes() -> ListIndexes {
    ListIndexes {
        collection: "User".into(),
        expected_data: json!({ "indexes": m::unordered(json!([])) }),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.direction")]
fn a_descending_vector_index_is_refused_without_creating_one() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collection().into(),
            descending_vector_index(None).into(),
            no_indexes().into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.direction")]
fn a_descending_vector_index_is_refused_inside_a_transaction() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            collection().into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            descending_vector_index(Some(0)).into(),
            no_indexes().into(),
            ListIndexes {
                txn: Some(0),
                ..no_indexes()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.direction")]
#[mantra_macros::req_test("defra.index.fields.parse")]
fn ascending_vectors_and_descending_ordered_indexes_remain_valid() {
    let mut ascending = descending_vector_index(None);
    ascending.index.fields[0].descending = false;
    ascending.expected_error = None;
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            collection().into(),
            ascending.into(),
            NewIndex {
                collection: "User".into(),
                index: IndexSpec {
                    name: "by_name".into(),
                    fields: vec![IndexField { name: "name".into(), descending: true }],
                    ..Default::default()
                },
                ..Default::default()
            }.into(),
            ListIndexes {
                collection: "User".into(),
                expected_data: json!({"indexes": m::unordered(json!([
                    m::object(json!({"Description": m::object(json!({"Name": "by_embedding", "Fields": [{"Name": "embedding", "Descending": false}]}))})),
                    m::object(json!({"Description": m::object(json!({"Name": "by_name", "Fields": [{"Name": "name", "Descending": true}]}))})),
                ]))}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("defra.index.fields.parse")]
fn cli_extra_colons_are_malformed_before_order_validation() {
    let mut actions = vec![
        collection().into(),
        NewIndex {
            collection: "User".into(),
            index: IndexSpec {
                name: "by_name".into(),
                fields: vec![IndexField {
                    name: "name:ASC".into(),
                    descending: false,
                }],
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for field in ["a:b:c", "a:DESC:c"] {
        actions.push(
            NewIndex {
                collection: "User".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: field.into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                expected_error: Some(format!(
                    "invalid or malformed field description. Field: {field}"
                )),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(ListIndexes {
        collection: "User".into(),
        expected_data: json!({"indexes": [m::object(json!({
            "Description": m::object(json!({"Name": "by_name", "Fields": [{"Name": "name", "Descending": false}]})),
        }))]}),
        ..Default::default()
    }.into());
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.direction")]
fn autocommit_authorization_precedes_index_kind_refusals() {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    let mut actions = vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: owner.clone(),
            ..Default::default()
        }
        .into(),
        AddCollection {
            common: owner.clone(),
            ..collection()
        }
        .into(),
        AddNACActorRelationship {
            relation: "get-collection".into(),
            target_identity_seed: Some(3),
            common: owner.clone(),
            ..Default::default()
        }
        .into(),
    ];
    for (seed, permission) in [(2, "get-collection"), (3, "new-index")] {
        for variant in 0..4 {
            let mut request = descending_vector_index(None);
            match variant {
                1 => {
                    request.index.unique = true;
                    request.index.fields[0].descending = false;
                }
                2 => {
                    request.index.fields.push(IndexField {
                        name: "name".into(),
                        descending: false,
                    });
                }
                3 => {
                    request.index.vector = None;
                    request.index.fields = vec![IndexField {
                        name: "name".into(),
                        descending: false,
                    }];
                    request.index.unique = true;
                    request.index.fulltext = Some(json!({}));
                }
                _ => {}
            }
            request.common.identity_seed = Some(seed);
            request.expected_error = Some(format!(
                "not authorized to perform operation. Permission: {permission}"
            ));
            actions.push(request.into());
        }
    }
    actions.push(
        ListIndexes {
            common: owner,
            ..no_indexes()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        // These two clients can submit full-text configs; CLI and Go cannot through this action.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp]),
        actions,
        ..Default::default()
    }
    .execute();
}
