//! Generated from the conformance scenarios of tests/integration/acp/dac/link_collection/reject_invalid_owner_update_perm_on_dri_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, AddDACPolicy, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.acp.dac.link.bad-policy")]
fn acp_link_collection_owner_missing_required_update_permission_label_on_dri_collection_rejected() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddDACPolicy {
                policy: r#"
description: a policy
name: test
resources:
- name: users
  permissions:
  - name: delete
  - name: read
  - name: share
  - name: decrypt
  - name: finalize
  relations:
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
 					type Users @policy(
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
                expected_error: Some("resource is missing required permission on policy.".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"
                    query {
                        __type (name: "Users") {
                            name
                            fields {
                                name
                                type {
                                    name
                                    kind
                                }
                            }
                        }
                    }
                "#
                .into(),
                expected_data: json!({ "__type": null }),
                ..Default::default()
            }
            .into(),
        ],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}
