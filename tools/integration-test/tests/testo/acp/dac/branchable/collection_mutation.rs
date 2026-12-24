//! Generated from the conformance scenarios of tests/integration/acp/dac/branchable/collection_mutation_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{
    AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, DeleteDoc, GetCollections,
    UpdateDoc, WaitForPeersEvents, WaitForSync,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.acp.dac.branchable.mutation")]
fn acp_branchable_collection_non_owner_cannot_share_collection() {
    TestCase {
        id: integration_test::scenario_id!(),
        skip: Some("a branchable collection cannot have a policy for now (defra.acp.collection_identity.not_branchable)"),
        actions: vec![
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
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
"#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy0", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(
                        r#"
	type Users @branchable @policy(
		id: ""#,
                    ),
                    Text::reference("policy0"),
                    Text::from(
                        r#"",
		resource: "users"
	) {
		name: String
		age: Int
	}
"#,
                    ),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([("collection0", "/collections/0/CollectionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                ..Default::default()
            }
            .into(),
            AddDACActorRelationship {
                target_identity_seed: Some(3),
                collection: "Users".into(),
                doc_id: Text::reference("collection0"),
                relation: "reader".into(),
                expected_error: Some("failed to add document actor relationship with acp".into()),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.acp.dac.branchable.mutation")]
fn acp_branchable_collection_stranger_cannot_delete_doc() {
    TestCase {
        id: integration_test::scenario_id!(),
        skip: Some("a branchable collection cannot have a policy for now (defra.acp.collection_identity.not_branchable)"),
        actions: vec![
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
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
"#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy0", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(
                        r#"
	type Users @branchable @policy(
		id: ""#,
                    ),
                    Text::reference("policy0"),
                    Text::from(
                        r#"",
		resource: "users"
	) {
		name: String
		age: Int
	}
"#,
                    ),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([("collection0", "/collections/0/CollectionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shahzad", "age": 28 })),
                common: Common {
                    identity_seed: Some(1),
                    retry: true,
                    capture: captures([("doc0_0", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_ids: Some(vec![
                    Text::reference("doc0_0"),
                    Text::reference("collection0"),
                ]),
                ..Default::default()
            }
            .into(),
            DeleteDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc0_0"),
                expected_error: Some("document not found or not authorized to access".into()),
                common: Common {
                    identity_seed: Some(2),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.acp.dac.branchable.mutation")]
fn acp_branchable_collection_stranger_cannot_update_doc() {
    TestCase {
        id: integration_test::scenario_id!(),
        skip: Some("a branchable collection cannot have a policy for now (defra.acp.collection_identity.not_branchable)"),
        actions: vec![
            AddDACPolicy {
                policy: r#"
description: a test policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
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
"#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy0", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from(
                        r#"
	type Users @branchable @policy(
		id: ""#,
                    ),
                    Text::reference("policy0"),
                    Text::from(
                        r#"",
		resource: "users"
	) {
		name: String
		age: Int
	}
"#,
                    ),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([("collection0", "/collections/0/CollectionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForPeersEvents {
                start: true,
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({ "name": "Shahzad", "age": 28 })),
                common: Common {
                    identity_seed: Some(1),
                    retry: true,
                    capture: captures([("doc0_0", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            WaitForSync {
                doc_ids: Some(vec![
                    Text::reference("doc0_0"),
                    Text::reference("collection0"),
                ]),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                collection: "Users".into(),
                doc_id: Text::reference("doc0_0"),
                doc_map: json!({ "age": 99 }),
                expected_error: Some("document not found or not authorized to access".into()),
                common: Common {
                    identity_seed: Some(2),
                    retry: true,
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        ],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}
