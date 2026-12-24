//! Generated from the conformance scenarios of tests/integration/collection_version/updates/replace/view_policy_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{AddCollection, AddDACPolicy, AddView, PatchCollection};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.collection_version.patch.dematerialize")]
fn col_version_update_replace_is_materialized_given_policy_on_non_m_aterialized_view_errors() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddDACPolicy {
                policy: r#"
                    name: test
                    description: a test policy which marks a collection in a database as a resource
                    resources:
                    - name: userView
                      permissions:
                      - name: read
                        expr: reader
                      - name: share
                        expr: reader
                      - name: decrypt
                        expr: reader
                      - name: finalize
                      - name: update
                      - name: delete
                      relations:
                      - name: reader
                        types:
                        - actor
                      - name: admin
                        manages:
                        - reader
                        types:
                        - actor
                "#
                .into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: r#"
                    type User {
                        name: String
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: Text::concat([
                    Text::from("\n                    type UserView @policy(\n                        id: \""),
                    Text::reference("policy"),
                    Text::from("\",\n                        resource: \"userView\"\n                    ) @materialized(if: false) {\n                        name: String\n                    }\n                "),
                ]),
                query: r#"
                    User {
                        name
                    }
                "#
                .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"
					[
						{
							"op": "replace",
							"path": "/UserView/IsMaterialized",
							"value": true
						}
					]
				"#
                .into(),
                expected_error: Some(
                    "materialized views do not support ACP. Collection: UserView".into(),
                ),
                ..Default::default()
            }
            .into(),
        ],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}
