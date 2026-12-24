//! Generated from the conformance scenarios of tests/integration/acp/dac/add_policy/with_perm_expr_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::AddDACPolicy;
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;

#[test]
#[mantra_macros::req_test("go.acp.dac.policy.permissions")]
fn acp_add_policy_empty_expression_in_permission_permission_is_accepted() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddDACPolicy {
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
  - name: update
  relations:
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

#[test]
#[mantra_macros::req_test("go.acp.dac.policy.invalid")]
fn acp_add_policy_permission_expr_with_owner_in_the_end_with_minus_errors_because_owner_is_in_expr()
{
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddDACPolicy {
            policy: r#"
name: test
description: a policy
resources:
- name: users
  permissions:
  - expr: owner
    name: delete
  - expr: reader - owner
    name: read
  - expr: reader - owner
    name: share
  - expr: reader - owner
    name: decrypt
  - name: finalize
  - expr: owner
    name: update
  relations:
  - name: reader
    types:
    - actor
"#
            .into(),
            expected_error: Some("permission cannot reference `owner` relation".into()),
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
