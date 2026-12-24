//! A held policy is listed as its author wrote it (`defra.acp.policy_listing`).

use serde_json::json;

const POLICY: &str = "name: Viewer Policy\ndescription: rows\nresources:\n  - name: users\n    relations:\n      - name: viewer\n        types: [actor]\n      - name: admin\n        types: [actor]\n        manages: [viewer]\n    permissions:\n      - name: read\n        expr: viewer\n      - name: share\n        expr: viewer\n      - name: decrypt\n        expr: viewer\n      - name: finalize\n      - name: update\n        expr: admin\n      - name: delete\n";

#[test]
#[mantra_macros::req_test("defra.acp.policy_listing")]
fn a_policy_is_listed_as_its_author_wrote_it() {
    let policy = acp::DacPolicy::from_text("p", POLICY).unwrap();
    assert_eq!(policy.name, "Viewer Policy");
    assert_eq!(policy.description, "rows");
    let relation = |name: &str, manages: &[&str], types: &[&str]| json!({"name": name, "expression": "this", "manages": manages, "types": types});
    let permission = |name: &str, expression: Option<&str>| json!({"name": name, "expression": expression, "manages": [], "types": []});
    assert_eq!(
        policy.resources_json(),
        json!([{
            "name": "users",
            "relations": [
                relation("owner", &[], &["actor"]),
                relation("viewer", &[], &["actor"]),
                relation("admin", &["viewer"], &["actor"]),
                permission("read", Some("viewer")),
                permission("share", Some("viewer")),
                permission("decrypt", Some("viewer")),
                permission("finalize", None),
                permission("update", Some("admin")),
                permission("delete", None),
            ],
        }])
    );
}
