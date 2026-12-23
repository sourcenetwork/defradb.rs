//! `spec: defra`: every resource declares the document permissions.

use integration_test::test_case::TestCase;

use super::super::create_gate::common::{add_policy, Action};
use super::common::{refused, CLIENTS};

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

const FILES: &str = r#"
spec: defra
name: files
resources:
- name: file
  relations:
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#;

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.spec_defra")]
fn a_resource_with_the_document_permissions_is_accepted() {
    run(vec![
        add_policy(FILES, "files"),
        add_policy(&FILES.replace("spec: defra", "spec: DeFrA"), "mixed"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.spec_defra")]
fn a_resource_without_one_is_refused() {
    run(vec![
        refused(
            &FILES.replace("  - name: update\n", ""),
            "resource `file`: specification Defra requires the permission `update`",
        ),
        refused(
            &FILES.replace("  - name: delete\n", "  - name: write\n"),
            "resource `file`: specification Defra requires the permission `delete`",
        ),
        add_policy(
            &FILES
                .replace("spec: defra\n", "")
                .replace("  - name: delete\n", ""),
            "open",
        ),
    ]);
}
