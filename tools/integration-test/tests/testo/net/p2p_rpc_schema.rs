//! Collections, indexes, lenses and views over P2P (`defra.net.p2p_rpc`): each
//! operation answers what the same node's HTTP API answers to the same call.
//! The target runs in development mode and serves HTTP beside P2P, and a call
//! is made as nobody.

use db::client::wire::{CreateIndexBody, IndexedFieldBody};
use defra_p2p_adapter::rpc::frame::{Operation, Truncation};
use integration_test::actions::{Actions, CallPeer, NewNode, PeerOperation};
use integration_test::m;
use serde_json::{json, Value};

use super::p2p_rpc::{add_users, ask, holds, nodes_with, run};

const USERS: &str = "type Users { name: String }";
const MISSING: &str = "Nope";

fn target() -> Vec<Actions> {
    nodes_with(
        true,
        NewNode {
            serve_http: true,
            ..Default::default()
        },
    )
}

fn api(operation: Operation) -> PeerOperation {
    PeerOperation::Api(Box::new(operation))
}

fn call(operation: Operation) -> CallPeer {
    CallPeer {
        same_as_http: true,
        ..ask(None, api(operation))
    }
}

fn in_txn(txn: usize, operation: Operation) -> CallPeer {
    CallPeer {
        txn: Some(txn),
        ..call(operation)
    }
}

/// An operation both APIs answer, with `data` when it is not left unchecked.
fn answers(call: CallPeer, data: Value) -> Actions {
    CallPeer {
        expected_data: data,
        ..call
    }
    .into()
}

/// An operation both APIs refuse with a message holding `error`.
fn refuses(call: CallPeer, error: &str) -> Actions {
    CallPeer {
        expected_error: Some(error.into()),
        ..call
    }
    .into()
}

fn by_name() -> CreateIndexBody {
    CreateIndexBody {
        name: Some("by_name".into()),
        fields: vec![IndexedFieldBody {
            name: "name".into(),
            descending: false,
        }],
        unique: false,
        vector: None,
        fulltext: None,
        build_in_background: false,
    }
}

/// One index of a listing: its collection and the parts of its description.
fn listed_index(collection: &str, description: Value) -> Value {
    m::object(json!({ "CollectionName": collection, "Description": m::object(description) }))
}

fn get(name: &str) -> Operation {
    Operation::GetCollections {
        name: Some(name.into()),
        version_id: None,
        collection_id: None,
        get_inactive: None,
    }
}

fn refresh() -> Operation {
    Operation::RefreshViews {
        name: None,
        names: Some(vec![MISSING.into()]),
        version_id: None,
        collection_id: None,
        get_inactive: None,
    }
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn collection_operations_answer_as_http_does() {
    run(vec![
        target(),
        vec![
            add_users(None),
            answers(
                call(Operation::AddCollection {
                    sdl: USERS.into(),
                    if_missing: true,
                }),
                Value::Null,
            ),
            refuses(
                call(Operation::AddCollection {
                    sdl: "type Broken {".into(),
                    if_missing: false,
                }),
                "schema parse error",
            ),
            answers(call(get("Users")), Value::Null),
            answers(call(get(MISSING)), json!([])),
            answers(
                call(Operation::CollectionExists {
                    name: "Users".into(),
                }),
                json!({ "exists": true }),
            ),
            answers(
                call(Operation::CollectionExists {
                    name: MISSING.into(),
                }),
                json!({ "exists": false }),
            ),
            answers(call(Operation::ListActions), Value::Null),
            refuses(
                call(Operation::PatchCollections {
                    patch: json!("not a patch"),
                    migration: None,
                }),
                "invalid patch",
            ),
            refuses(
                call(Operation::SetActiveCollection {
                    version_id: "not a version".into(),
                }),
                "collection not found",
            ),
            refuses(
                call(Operation::TruncateCollection {
                    name: MISSING.into(),
                    filter: Truncation::All,
                }),
                "not found",
            ),
            refuses(
                call(Operation::TruncateCollection {
                    name: "Users".into(),
                    filter: Truncation::Matching(Value::Null),
                }),
                "filter is required",
            ),
            refuses(
                call(Operation::PurgeDocuments {
                    name: "Users".into(),
                    doc_ids: vec!["not a document".into()],
                }),
                "malformed document ID",
            ),
            refuses(
                call(Operation::PruneHistory {
                    name: MISSING.into(),
                }),
                "not found",
            ),
            answers(
                call(Operation::DeleteCollectionVersions {
                    version_ids: Vec::new(),
                }),
                Value::Null,
            ),
            refuses(
                call(Operation::DeleteCollections {
                    names: vec![MISSING.into()],
                    active_only: false,
                }),
                "not found",
            ),
            holds(None, "query { Users { name } }", json!({ "Users": [] })),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn index_operations_answer_as_http_does() {
    run(vec![
        target(),
        vec![
            add_users(None),
            answers(
                call(Operation::ListIndexes {
                    collection: Some("Users".into()),
                }),
                json!([]),
            ),
            answers(call(Operation::ListIndexes { collection: None }), json!({})),
            refuses(
                call(Operation::ListIndexes {
                    collection: Some(MISSING.into()),
                }),
                "",
            ),
            refuses(
                call(Operation::CreateIndex {
                    collection: MISSING.into(),
                    index: by_name(),
                }),
                "",
            ),
            refuses(
                call(Operation::CreateIndex {
                    collection: "Users".into(),
                    index: CreateIndexBody {
                        fields: Vec::new(),
                        ..by_name()
                    },
                }),
                "",
            ),
            refuses(
                call(Operation::DeleteIndex {
                    collection: "Users".into(),
                    name: "by_name".into(),
                }),
                "",
            ),
            answers(
                call(Operation::ListEncryptedIndexes {
                    collection: "Users".into(),
                }),
                json!([]),
            ),
            answers(call(Operation::ListAllEncryptedIndexes), json!({})),
            refuses(
                call(Operation::AddEncryptedIndex {
                    collection: MISSING.into(),
                    field_name: None,
                }),
                "",
            ),
            refuses(
                call(Operation::DeleteEncryptedIndex {
                    collection: "Users".into(),
                    field: "name".into(),
                }),
                "",
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn lens_and_view_operations_answer_as_http_does() {
    run(vec![
        target(),
        vec![
            add_users(None),
            answers(call(Operation::ListLenses), json!({ "lenses": {} })),
            refuses(
                call(Operation::SetMigration {
                    config: "not json".into(),
                }),
                "invalid lens config JSON",
            ),
            refuses(
                call(Operation::AddLens {
                    lens: json!({ "Lenses": "not a list" }),
                }),
                "",
            ),
            refuses(
                call(Operation::AddView {
                    query: "Nope { name }".into(),
                    sdl: "type Names @materialized(if: false) { name: String }".into(),
                    transform: None,
                }),
                "",
            ),
            answers(
                call(Operation::RefreshViews {
                    name: None,
                    names: None,
                    version_id: None,
                    collection_id: None,
                    get_inactive: None,
                }),
                json!({}),
            ),
            answers(call(refresh()), json!({})),
            answers(
                call(Operation::GcDownsampleHistories { names: None }),
                json!({}),
            ),
            answers(
                call(Operation::GcDownsampleHistories {
                    names: Some(names_of(MISSING)),
                }),
                json!({}),
            ),
        ],
    ]);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_refresh_of_one_view_leaves_the_others_as_they_were() {
    let refresh_one = |name: &str| {
        answers(
            call(Operation::RefreshViews {
                name: Some(name.into()),
                names: None,
                version_id: None,
                collection_id: None,
                get_inactive: None,
            }),
            json!({}),
        )
    };
    let view = Operation::AddView {
        query: "Users { name }".into(),
        sdl: "type UserNames @materialized(if: true) { name: String }".into(),
        transform: None,
    };
    let add = r#"mutation { add_Users(input: [{ name: "Ada" }]) { name } }"#;
    let shown = "query { UserNames { name } }";
    run(vec![
        target(),
        vec![
            add_users(None),
            answers(ask(None, api(view)), Value::Null),
            ask(None, PeerOperation::Request(add.into())).into(),
            refresh_one(MISSING),
            holds(None, shown, json!({ "UserNames": [] })),
            refresh_one("UserNames"),
            holds(None, shown, json!({ "UserNames": [{ "name": "Ada" }] })),
        ],
    ]);
}

fn names_of(name: &str) -> Vec<String> {
    vec![name.into()]
}

/// Operations that have a transaction form run in the transaction the call
/// names, and answer in it what the HTTP API answers in one; the others refuse
/// a call that names one. The transaction's work is out of view outside it.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.transactions")]
fn an_operation_runs_in_the_transaction_it_names_or_refuses_one() {
    let refused_in_txn = |operation: Operation, error: &str| {
        refuses(
            CallPeer {
                txn: Some(0),
                ..ask(None, api(operation))
            },
            error,
        )
    };
    let listed = || CallPeer {
        txn: Some(0),
        ..ask(
            None,
            api(Operation::ListIndexes {
                collection: Some("Users".into()),
            }),
        )
    };
    run(vec![
        target(),
        vec![
            add_users(None),
            ask(None, PeerOperation::Begin).into(),
            answers(
                in_txn(
                    0,
                    Operation::AddCollection {
                        sdl: "type Books { title: String }".into(),
                        if_missing: false,
                    },
                ),
                Value::Null,
            ),
            answers(in_txn(0, get("Users")), Value::Null),
            refuses(
                in_txn(
                    0,
                    Operation::ListIndexes {
                        collection: Some(MISSING.into()),
                    },
                ),
                "not found",
            ),
            answers(in_txn(0, Operation::ListLenses), json!({ "lenses": {} })),
            answers(
                in_txn(0, Operation::ListIndexes { collection: None }),
                Value::Null,
            ),
            answers(
                in_txn(
                    0,
                    Operation::CreateIndex {
                        collection: "Users".into(),
                        index: by_name(),
                    },
                ),
                Value::Null,
            ),
            answers(
                listed(),
                json!([listed_index("Users", json!({ "Name": "by_name" }))]),
            ),
            refused_in_txn(
                Operation::CollectionExists {
                    name: "Users".into(),
                },
                "checking a collection cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::DeleteCollectionVersions {
                    version_ids: Vec::new(),
                },
                "deleting collection versions cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::DeleteCollections {
                    names: vec!["Users".into()],
                    active_only: false,
                },
                "deleting collections cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::TruncateCollection {
                    name: "Users".into(),
                    filter: Truncation::All,
                },
                "truncating a collection cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::ListActions,
                "listing actions cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::GcDownsampleHistories { names: None },
                "collecting downsample histories cannot run in a transaction",
            ),
            refused_in_txn(
                Operation::PruneHistory {
                    name: "Users".into(),
                },
                "history prune cannot run in a transaction",
            ),
            CallPeer {
                txn: Some(0),
                ..ask(None, PeerOperation::Discard)
            }
            .into(),
            answers(
                call(Operation::ListIndexes {
                    collection: Some("Users".into()),
                }),
                json!([]),
            ),
            answers(call(get("Books")), json!([])),
        ],
    ]);
}

/// An index created over P2P outside a transaction keeps the direction of
/// each of its fields, in what the call answers and in every listing.
#[test]
#[mantra_macros::req_test("defra.index.cli.new-directions")]
fn an_index_made_over_p2p_keeps_its_descending_fields() {
    let fields =
        json!([{ "Name": "title", "Descending": false }, { "Name": "year", "Descending": true }]);
    let index = CreateIndexBody {
        name: Some("by_title_year".into()),
        fields: vec![
            IndexedFieldBody {
                name: "title".into(),
                descending: false,
            },
            IndexedFieldBody {
                name: "year".into(),
                descending: true,
            },
        ],
        ..by_name()
    };
    run(vec![
        target(),
        vec![
            CallPeer {
                same_as_http: false,
                ..call(Operation::AddCollection {
                    sdl: "type Book { title: String year: Int }".into(),
                    if_missing: false,
                })
            }
            .into(),
            answers(
                CallPeer {
                    same_as_http: false,
                    ..call(Operation::CreateIndex {
                        collection: "Book".into(),
                        index,
                    })
                },
                json!({ "Name": "by_title_year", "ID": 1, "Fields": fields,
                    "Kind": 0, "KindDescription": { "Unique": false, "Fields": fields },
                    "Unique": false }),
            ),
            answers(
                call(Operation::ListIndexes {
                    collection: Some("Book".into()),
                }),
                json!([listed_index(
                    "Book",
                    json!({ "Name": "by_title_year", "Fields": fields })
                )]),
            ),
            answers(
                call(Operation::ListIndexes { collection: None }),
                json!({ "Book": [listed_index("Book", json!({ "Name": "by_title_year", "Fields": fields }))] }),
            ),
        ],
    ]);
}
