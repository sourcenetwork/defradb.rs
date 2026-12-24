//! Set CRDT fields: create, add, remove, re-add and replace through GraphQL.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go has no set CRDT, so only the Rust node runs these.
const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn query(tags: serde_json::Value) -> Actions {
    Request {
        request: "query { Item { name tags } }".into(),
        expected_data: json!({ "Item": [{ "name": "one", "tags": tags }] }),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn set_create_and_replace_sort_and_deduplicate() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { add_Item(input: {name: "one", tags: ["b", "a", "a"]}) { tags } }"#
                    .into(),
            expected_data: json!({ "add_Item": [{"tags": ["a", "b"]}] }),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: ["c", "b", "b"]}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: []}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!([])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

/// An upsert that creates a named document prepares its set input the same
/// way a plain create does.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn set_upsert_create_sorts_and_deduplicates() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { upsert_Item(filter: {name: {_eq: "missing"}}, add: {name: "two", tags: ["b", "a", "a"]}, update: {tags: ["a"]}) { tags } }"#.into(),
            expected_data: json!({ "upsert_Item": [{ "tags": ["a", "b"] }] }),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Item { name tags } }".into(),
            expected_data: json!({ "Item": [{ "name": "two", "tags": ["a", "b"] }] }),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.merge")]
fn set_add_remove_replace_and_readd() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["b", "c"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: ["a", "a"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["a"]}}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["a", "b", "c"])),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: ["b"]}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        query(json!(["b"])),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_is_refused_on_a_scalar_field() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        ..TestCase::from_actions(vec![AddCollection {
            sdl: "type Item { tags: String @crdt(type: set) }".into(),
            expected_error: Some("CRDT type set can't be assigned to field kind String".into()),
            ..Default::default()
        }
        .into()])
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_add_and_remove_take_lists() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: "b"}}) { _docID } }"#
                    .into(),
            expected_error: Some("`add` on `tags` takes a list of elements".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: "a"}}) { _docID } }"#
                    .into(),
            expected_error: Some("`remove` on `tags` takes a list of elements".into()),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_values_take_a_list_of_the_declared_element_type_or_null() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Item(input: {name: "one", tags: "b"}) { _docID } }"#
                    .into(),
                expected_error: Some(
                    "a set field takes a list of its element type, or null".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn set_values_take_elements_of_the_declared_type() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Item { name: String tags: [String!] @crdt(type: set) }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Item(input: {name: "one", tags: [1]}) { _docID } }"#
                    .into(),
                expected_error: Some("tags takes a list of [String!] values".into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn non_set_fields_refuse_add_and_remove() {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Item { name: String tags: [String!] }".into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(json!({ "name": "one", "tags": ["a"] })),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {tags: ["b"]}}) { _docID } }"#
                    .into(),
            expected_error: Some("LwwRegister fields do not support add".into()),
            ..Default::default()
        }
        .into(),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {tags: ["a"]}}) { _docID } }"#
                    .into(),
            expected_error: Some("LwwRegister fields do not support remove".into()),
            ..Default::default()
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn add_item(sdl: &str, doc: serde_json::Value) -> Vec<Actions> {
    vec![
        AddCollection {
            sdl: sdl.into(),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Item".into(),
            doc_map: Some(doc),
            ..Default::default()
        }
        .into(),
    ]
}

fn read(selection: &str, expected: serde_json::Value) -> Actions {
    Request {
        request: format!("query {{ Item {{ {selection} }} }}").into(),
        expected_data: json!({ "Item": [expected] }),
        ..Default::default()
    }
    .into()
}

/// A set created as null holds nothing and reads `null`, as an unwritten field
/// does; an update with null removes every element.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn a_null_set_holds_nothing_and_a_null_update_empties_it() {
    let mut actions = add_item(
        "type Item { name: String nums: [Int!] @crdt(type: set) tags: [String!] @crdt(type: set) }",
        json!({ "name": "one", "nums": null, "tags": ["a", "b"] }),
    );
    actions.extend([
        read("nums tags", json!({ "nums": null, "tags": ["a", "b"] })),
        Request {
            request:
                r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {tags: null}) { _docID } }"#
                    .into(),
            ..Default::default()
        }
        .into(),
        read("nums tags", json!({ "nums": null, "tags": [] })),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A set reads in the order of its values: numbers by value, strings by their
/// text, times by the instant.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn a_set_reads_in_value_order() {
    let mut actions = add_item(
        "type Item { ints: [Int!] @crdt(type: set) floats: [Float64!] @crdt(type: set) words: [String!] @crdt(type: set) times: [DateTime!] @crdt(type: set) }",
        json!({
            "ints": [10, -1, 3, -20],
            "floats": [100000.1, 1.5, -2.0],
            "words": ["b", "aa"],
            "times": ["2020-01-01T00:00:00Z", "2019-06-01T00:00:00.5Z"],
        }),
    );
    actions.push(read(
        "ints floats words times",
        json!({
            "ints": [-20, -1, 3, 10],
            "floats": [-2, 1.5, 100000.1],
            "words": ["aa", "b"],
            "times": ["2019-06-01T00:00:00.5Z", "2020-01-01T00:00:00Z"],
        }),
    ));
    run(integration_test::scenario_id!(), actions);
}

/// An element is the instant: one time written with two offsets is one
/// element, kept in UTC, and removing either spelling removes it.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn one_instant_written_with_two_offsets_is_one_element() {
    let mut actions = add_item(
        "type Item { name: String times: [DateTime!] @crdt(type: set) }",
        json!({ "name": "one", "times": ["2020-01-01T00:00:00Z", "2020-01-01T01:00:00+01:00"] }),
    );
    actions.extend([
        read("times", json!({ "times": ["2020-01-01T00:00:00Z"] })),
        Request {
            request: r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {times: ["2020-01-01T02:00:00+02:00"]}}) { _docID } }"#.into(),
            ..Default::default()
        }
        .into(),
        read("times", json!({ "times": [] })),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A Set read before year 1 returns a UTC value with a signed year. Passing
/// that value back to remove must address the element it read.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn a_signed_year_set_value_can_be_removed_using_its_utc_read() {
    let mut actions = add_item(
        "type Item { name: String times: [DateTime!] @crdt(type: set) }",
        json!({ "name": "early", "times": ["0000-01-01T00:00:00+01:00"] }),
    );
    actions.extend([
        read("times", json!({ "times": ["-0001-12-31T23:00:00Z"] })),
        Request {
            request: r#"mutation { update_Item(filter: {name: {_eq: "early"}}, input: {remove: {times: ["-0001-12-31T23:00:00Z"]}}) { _docID } }"#.into(),
            ..Default::default()
        }
        .into(),
        read("times", json!({ "times": [] })),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A plain `[DateTime!]` field accepts the signed-year UTC spelling too, and
/// keeps it as DateTime once stored, so a later update to the document passes
/// validation and the value reads back unchanged.
#[test]
#[mantra_macros::req_test("defra.crdt.lww_projection.offset")]
fn a_signed_year_lww_datetime_array_survives_an_update() {
    let mut actions = add_item(
        "type Item { name: String times: [DateTime!] maybe: [DateTime] }",
        json!({
            "name": "early",
            "times": ["-0001-12-31T23:00:00Z"],
            "maybe": ["-0001-12-31T23:00:00Z"],
        }),
    );
    actions.extend([
        Request {
            request: r#"mutation { update_Item(filter: {name: {_eq: "early"}}, input: {name: "later"}) { _docID } }"#.into(),
            ..Default::default()
        }
        .into(),
        read(
            "name times maybe",
            json!({
                "name": "later",
                "times": ["-0001-12-31T23:00:00Z"],
                "maybe": ["-0001-12-31T23:00:00Z"],
            }),
        ),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A set field the create leaves out reads `null`, as one created as null
/// does, while one created with `[]` reads `[]`.
#[test]
#[mantra_macros::req_test("defra.set_crdt.field")]
fn a_set_left_out_of_the_create_reads_null() {
    let mut actions = add_item(
        "type Item { name: String nums: [Int!] @crdt(type: set) tags: [String!] @crdt(type: set) }",
        json!({ "name": "one", "tags": [] }),
    );
    actions.push(read("nums tags", json!({ "nums": null, "tags": [] })));
    run(integration_test::scenario_id!(), actions);
}

/// GraphQL create and update refuse a Float32 that overflows to infinity, and
/// fold the two zero spellings into one positive zero that reads back.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_graphql_set_refuses_non_finite_and_folds_zero() {
    run(
        integration_test::scenario_id!(),
        vec![
            AddCollection {
                sdl: "type Item { name: String floats: [Float32!] @crdt(type: set) }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Item(input: {name: "one", floats: [1e39]}) { _docID } }"#
                    .into(),
                expected_error: Some("floats cannot hold a non-finite number".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { add_Item(input: {name: "one", floats: [-0.0, 0.0]}) { floats } }"#
                        .into(),
                expected_data: json!({ "add_Item": [{ "floats": [0] }] }),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {floats: [1e39]}}) { _docID } }"#
                        .into(),
                expected_error: Some("floats cannot hold a non-finite number".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {floats: [1e39]}) { _docID } }"#
                        .into(),
                expected_error: Some("floats cannot hold a non-finite number".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {floats: [-0.0, 0.0]}) { floats } }"#
                        .into(),
                expected_data: json!({ "update_Item": [{ "floats": [0] }] }),
                ..Default::default()
            }
            .into(),
            read("floats", json!({ "floats": [0] })),
        ],
    );
}

/// GraphQL create and update pass a leap second through to the set guard, which
/// refuses it with the field's name, and the add/remove spelling does too.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_graphql_set_refuses_a_leap_second() {
    run(
        integration_test::scenario_id!(),
        vec![
            AddCollection {
                sdl: "type Item { name: String times: [DateTime!] @crdt(type: set) }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { add_Item(input: {name: "one", times: ["2016-12-31T23:59:60Z"]}) { _docID } }"#
                        .into(),
                expected_error: Some("times cannot hold a leap second".into()),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Item".into(),
                doc_map: Some(json!({ "name": "one", "times": ["2024-01-01T00:00:00Z"] })),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {add: {times: ["2016-12-31T23:59:60Z"]}}) { _docID } }"#
                        .into(),
                expected_error: Some("times cannot hold a leap second".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {times: ["2016-12-31T23:59:60Z"]}) { _docID } }"#
                        .into(),
                expected_error: Some("times cannot hold a leap second".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request:
                    r#"mutation { update_Item(filter: {name: {_eq: "one"}}, input: {remove: {times: ["2016-12-31T23:59:60Z"]}}) { _docID } }"#
                        .into(),
                expected_error: Some("times cannot hold a leap second".into()),
                ..Default::default()
            }
            .into(),
            read(
                "times",
                json!({ "times": ["2024-01-01T00:00:00Z"] }),
            ),
        ],
    );
}

/// A peer operation carrying an unrepresentable instant is refused with the
/// field's name; no client can send one through GraphQL.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_peer_set_operation_refuses_an_unrepresentable_time() {
    use schema::{CType, FieldDescription, FieldKind};

    let mut data = Vec::new();
    ciborium::into_writer(
        &ciborium::Value::Map(vec![
            (
                ciborium::Value::Text("kind".into()),
                ciborium::Value::Text("Time".into()),
            ),
            (
                ciborium::Value::Text("add".into()),
                ciborium::Value::Array(vec![ciborium::Value::Map(vec![(
                    ciborium::Value::Text("Time".into()),
                    ciborium::Value::Map(vec![
                        (
                            ciborium::Value::Text("seconds".into()),
                            ciborium::Value::Integer(i64::MAX.into()),
                        ),
                        (
                            ciborium::Value::Text("nanoseconds".into()),
                            ciborium::Value::Integer(0.into()),
                        ),
                    ]),
                )])]),
            ),
            (
                ciborium::Value::Text("remove".into()),
                ciborium::Value::Array(vec![]),
            ),
            (
                ciborium::Value::Text("nonce".into()),
                ciborium::Value::Integer(0.into()),
            ),
        ]),
        &mut data,
    )
    .unwrap();
    let field = FieldDescription::new("1", "times", FieldKind::datetime_array(), CType::Set);
    let set = crdt::field::native(CType::Set).unwrap();
    let error = set
        .tagged()
        .unwrap()
        .effect(&field, None, &data, b"peer", 1, &|_| true)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "times cannot hold an unrepresentable time"
    );
}

/// Direct create and update through the set CRDT refuse non-finite floats and
/// leap seconds, and fold the two zero spellings into one positive zero.
#[test]
#[mantra_macros::req_test("defra.set_crdt.errors")]
fn a_set_create_and_update_refuse_invalid_elements() {
    use db::{AutoCommitMutator, DB};
    use document::{Document, NormalValue};
    use query::mutator::DocMutator;
    use rapidhash::RapidHashSet;
    use std::sync::Arc;
    use storage::RegolithStore;

    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Item { name: String floats: [Float64!] @crdt(type: set) times: [DateTime!] @crdt(type: set) }",
        )
        .await
        .unwrap();
        let schema = db.require_collection("Item").unwrap().schema_arc();
        let auto = AutoCommitMutator::new(db);

        let doc = |floats: NormalValue, times: NormalValue| {
            let mut doc = Document::new(schema.clone());
            doc.set("name", "one").unwrap();
            doc.set("floats", floats).unwrap();
            doc.set("times", times).unwrap();
            doc
        };
        let stamp = document::parse_rfc3339("2024-01-01T00:00:00Z").unwrap();
        let fine = NormalValue::TimeArray(vec![stamp]);
        let leap = chrono::DateTime::parse_from_rfc3339("2016-12-31T23:59:60Z").unwrap();

        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = auto
                .create(
                    "Item",
                    doc(NormalValue::Float64Array(vec![value]), fine.clone()),
                )
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "failed to compute document blocks: floats cannot hold a non-finite number",
                "{value} create error"
            );
        }
        let error = auto
            .create(
                "Item",
                doc(
                    NormalValue::Float64Array(vec![1.0]),
                    NormalValue::TimeArray(vec![leap]),
                ),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "failed to compute document blocks: times cannot hold a leap second",
            "leap second create error"
        );

        let created = auto
            .create(
                "Item",
                doc(
                    NormalValue::Float64Array(vec![-0.0, 0.0]),
                    fine.clone(),
                ),
            )
            .await
            .unwrap();
        let id = created.doc_id;
        let stored_created = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let Some(NormalValue::Float64Array(values)) = stored_created.get("floats") else {
            panic!("a float set reads as floats");
        };
        assert_eq!(values.len(), 1, "both zero spellings are one element");
        assert_eq!(values[0].to_bits(), 0.0_f64.to_bits(), "the sign is folded");
        let fields = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_string())
                .collect::<RapidHashSet<_>>()
        };

        for (floats, times, expected) in [
            (
                NormalValue::Float64Array(vec![f64::NAN]),
                fine.clone(),
                "floats cannot hold a non-finite number",
            ),
            (
                NormalValue::Float64Array(vec![1.0]),
                NormalValue::TimeArray(vec![leap]),
                "times cannot hold a leap second",
            ),
        ] {
            let mut patch = auto.get_for_update("Item", &id).await.unwrap().unwrap();
            patch.set("floats", floats).unwrap();
            patch.set("times", times).unwrap();
            let error = auto
                .update("Item", patch, fields(&["floats", "times"]))
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), expected, "update error");
        }
        let stored = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        assert_eq!(
            stored.get("floats"),
            Some(&NormalValue::Float64Array(vec![0.0])),
            "a refused update leaves the stored set unchanged"
        );

        let mut patch = stored;
        patch
            .set(
                "floats",
                NormalValue::Float64Array(vec![1.0, 0.0, -0.0]),
            )
            .unwrap();
        auto.update("Item", patch, fields(&["floats"]))
            .await
            .unwrap();
        let updated = auto.get_for_update("Item", &id).await.unwrap().unwrap();
        let Some(NormalValue::Float64Array(values)) = updated.get("floats") else {
            panic!("a float set reads as floats");
        };
        assert_eq!(values.len(), 2, "both zero spellings are one element");
        assert_eq!(values[0], 0.0);
        assert_eq!(values[1], 1.0);
    })
    .unwrap();
}
