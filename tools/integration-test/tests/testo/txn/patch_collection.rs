//! Generated from the conformance scenarios of tests/integration/txn/patch_collection_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{
    AddCollection, PatchCollection, Request, TxnBegin, TxnCommit, TxnDiscard,
};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.txn.definitions.commit-visible")]
fn txn_patch_collection_with_commit_succeeds() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        email: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"
					[
						{ "op": "remove", "path": "/Users/Fields/2" }
					]
				"#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: "{ Users { name } }".into(),
                expected_error: Some(r#"Cannot query field "name" on type "Users"."#.into()),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                                        Users {
                                            name
                                            email
                                        }
                                    }
                "#
                .into(),
                expected_error: Some(r#"Cannot query field "name" on type "Users"."#.into()),
                ..Default::default()
            }
            .into(),
        ],
        // The secondary-index multiplier indexes every field, and a patch may not remove or replace an indexed field, as Go's: https://github.com/sourcenetwork/defradb/issues/4722
        multiplier_excludes: &["secondary-index"],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.txn.definitions.commit-visible")]
fn txn_patch_collection_added_in_the_same_transaction_is_visible() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            TxnBegin::default().into(),
            AddCollection {
                txn: Some(0),
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch:
                    r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":11}}]"#
                        .into(),
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: "{ Users { name email } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name email } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.txn.definitions.uncommitted-invisible")]
fn txn_patch_collection_without_commit_patch_not_applied() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"
                    type Users {
                        name: String
                        email: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"
					[
						{ "op": "remove", "path": "/Users/Fields/2" }
					]
				"#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                                        Users {
                                            name
                                            email
                                        }
                                    }
                "#
                .into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { name email } }".into(),
                expected_data: json!({ "Users": [] }),
                ..Default::default()
            }
            .into(),
        ],
        // The secondary-index multiplier indexes every field, and a patch may not remove or replace an indexed field, as Go's: https://github.com/sourcenetwork/defradb/issues/4722
        multiplier_excludes: &["secondary-index"],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection_version.migrations.query.txn")]
fn txn_patch_collection_uses_its_lens_before_commit() {
    use integration_test::actions::shared::{Lens, LensModule};
    use integration_test::actions::AddDoc;

    let query = "{ Users { name verified } }";
    let migrated = json!({"Users": [{"name": "John", "verified": true}]});
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "John"})),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"verified","Kind":"Boolean"}}]"#.into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        arguments: json!({"dst": "verified", "value": true}),
                        path: "bin/lenses/set-default.wasm".into(),
                    }]),
                }),
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: query.into(),
                expected_data: migrated.clone(),
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                expected_error: Some(r#"Cannot query field "verified" on type "Users"."#.into()),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: query.into(),
                expected_data: migrated,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.atomicity")]
fn txn_failed_patch_rolls_back_only_its_own_changes() {
    use integration_test::actions::shared::{Lens, LensModule};
    use integration_test::ClientType;

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[
            ClientType::InProcess,
            ClientType::RustHttp,
            ClientType::GoHttp,
            ClientType::Cli,
        ]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String } type Empty { value: String }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            PatchCollection {
                txn: Some(0),
                patch:
                    r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":11}}]"#
                        .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"[
                    {"op":"remove","path":"/Empty"},
                    {"op":"add","path":"/Users/Fields/-","value":{"Name":"verified","Kind":11}}
                ]"#
                .into(),
                lens: Some(Lens {
                    lenses: Some(vec![LensModule {
                        path: "file:///defra-missing-txn-patch-test-module.wasm".into(),
                        ..Default::default()
                    }]),
                }),
                expected_error: Some("defra-missing-txn-patch-test-module.wasm".into()),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Users { email } Empty { value } }".into(),
                expected_data: json!({"Users": [], "Empty": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
