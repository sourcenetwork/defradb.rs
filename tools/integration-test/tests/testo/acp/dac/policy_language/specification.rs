//! `spec: defra`: every resource declares the document permissions.

use integration_test::test_case::TestCase;

use super::super::create_gate::common::{add_collection, add_policy, Action};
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
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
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

const FIX: &str =
    "declare it on the resource, with the same expression as `read` to keep what omitting it meant";

/// Under `spec: defra` every resource names `share` and `decrypt`, a group
/// no collection is linked to included, and a refusal names the fix.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.spec_defra")]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
fn a_resource_without_share_or_decrypt_is_refused() {
    let group = "- name: group\n  relations:\n  - name: member\n    types:\n    - actor\n  permissions:\n  - name: read\n  - name: share\n  - name: update\n  - name: delete\n";
    run(vec![
        refused(
            &FILES.replace("  - name: share\n    expr: reader\n", ""),
            &format!("resource `file`: specification Defra requires the permission `share`: {FIX}"),
        ),
        refused(
            &format!("{FILES}{group}"),
            &format!(
                "resource `group`: specification Defra requires the permission `decrypt`: {FIX}"
            ),
        ),
        add_policy(
            &format!("{FILES}{group}").replace("spec: defra\n", ""),
            "open",
        ),
    ]);
}

/// Without the specification a policy may leave `share` or `decrypt` out
/// of a resource, and a collection linked to it is refused.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
#[mantra_macros::req_test("go.acp.dac.link.bad-policy")]
fn a_collection_on_a_resource_without_share_or_decrypt_is_refused() {
    let plain = FILES.replace("spec: defra\n", "");
    run(vec![
        add_policy(
            &plain.replace("  - name: share\n    expr: reader\n", ""),
            "noshare",
        ),
        add_collection(
            r#"type Files @policy(id: "{noshare}", resource: "file") { name: String }"#,
            &["noshare"],
            Some(&format!("ResourceName: file, Permission: share: {FIX}")),
        ),
        add_policy(
            &plain.replace("  - name: decrypt\n    expr: reader\n", ""),
            "nodecrypt",
        ),
        add_collection(
            r#"type Files @policy(id: "{nodecrypt}", resource: "file") { name: String }"#,
            &["nodecrypt"],
            Some(&format!("ResourceName: file, Permission: decrypt: {FIX}")),
        ),
        add_policy(&plain, "both"),
        add_collection(
            r#"type Files @policy(id: "{both}", resource: "file") { name: String }"#,
            &["both"],
            None,
        ),
    ]);
}

const FINALIZE_FIX: &str =
    "declare it on the resource, with no expression to keep what omitting it meant: only the owner finalizes";

/// Under `spec: defra` every resource names `finalize`, a group no
/// collection is linked to included, and a refusal names the fix.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.spec_defra")]
#[mantra_macros::req_test("defra.acp.policy_language.finalize")]
fn a_resource_without_finalize_is_refused() {
    let group = "- name: group\n  relations:\n  - name: member\n    types:\n    - actor\n  permissions:\n  - name: read\n  - name: share\n  - name: decrypt\n  - name: update\n  - name: delete\n";
    run(vec![
        refused(
            &FILES.replace("  - name: finalize\n", ""),
            &format!(
                "resource `file`: specification Defra requires the permission `finalize`: {FINALIZE_FIX}"
            ),
        ),
        refused(
            &format!("{FILES}{group}"),
            &format!(
                "resource `group`: specification Defra requires the permission `finalize`: {FINALIZE_FIX}"
            ),
        ),
        add_policy(
            &format!("{FILES}{group}").replace("spec: defra\n", ""),
            "open",
        ),
    ]);
}

/// Without the specification a policy may leave `finalize` out of a
/// resource, and a collection linked to it is refused; declared with no
/// expression it is accepted.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.finalize")]
#[mantra_macros::req_test("go.acp.dac.link.bad-policy")]
fn a_collection_on_a_resource_without_finalize_is_refused() {
    let plain = FILES.replace("spec: defra\n", "");
    run(vec![
        add_policy(&plain.replace("  - name: finalize\n", ""), "nofinalize"),
        add_collection(
            r#"type Files @policy(id: "{nofinalize}", resource: "file") { name: String }"#,
            &["nofinalize"],
            Some(&format!(
                "ResourceName: file, Permission: finalize: {FINALIZE_FIX}"
            )),
        ),
        add_policy(&plain, "declared"),
        add_collection(
            r#"type Files @policy(id: "{declared}", resource: "file") { name: String }"#,
            &["declared"],
            None,
        ),
    ]);
}
