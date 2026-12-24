//! Generated from the conformance scenarios of tests/integration/acp/dac/add_policy/with_extra_relations_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::AddDACPolicy;
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.acp.dac.policy.invalid")]
fn acp_add_policy_extra_duplicate_relations_error() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddDACPolicy {
            policy: r#"
                    name: a policy
                    description: a policy

                    actor:
                      name: actor

                    resources:
                      users:
                        permissions:
                          update:
                            expr: owner
                          delete:
                            expr: owner
                          read:
                            expr: owner + reader

                        relations:
                          owner:
                            types:
                              - actor
                          reader:
                            types:
                              - actor
                          joker:
                            types:
                              - actor

                          joker:
                            types:
                              - actor
                "#
            .into(),
            expected_error: Some(r#"key "joker" already set in map"#.into()),
            common: Common {
                identity_seed: Some(1),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.acp.dac.policy.permissions")]
fn acp_add_policy_extra_relations_valid_policy_id() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddDACPolicy {
            policy: r#"
description: a policy
name: a policy
resources:
- name: users
  permissions:
  - name: delete
  - expr: reader
    name: read
  - expr: reader
    name: share
  - expr: reader
    name: decrypt
  - name: finalize
  - name: update
  relations:
  - name: joker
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
                ..Default::default()
            },
            ..Default::default()
        }
        .into()],
        // Deviates from Go: DefraDB requires `share`, `decrypt` and `finalize` of a document resource, which Go does not have; each resource that names `read` names `share` and `decrypt` with `read`'s expression and `finalize` with none, which keeps what the policy meant.
        ..Default::default()
    }
    .execute();
}
