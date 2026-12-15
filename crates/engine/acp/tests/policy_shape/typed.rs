//! Every relation of a document policy declares its `types`.

use super::{refusal, NOTE};

fn untyped(relation: &str) -> String {
    format!("relation '{relation}' declares no types: every relation of a document policy must name the subjects it accepts (actor, a resource, or resource->relation)")
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.typed_relations")]
fn a_relation_without_types_is_refused() {
    let error = refusal(
        r#"
name: open
resources:
- name: doc
  relations:
  - name: admin
    types: [actor]
    manages: [reader]
  - name: reader
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#,
    );
    assert!(error.contains(&untyped("doc.reader")), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.typed_relations")]
fn a_manager_without_types_is_refused_before_the_hierarchy_is_checked() {
    let error = refusal(
        r#"
name: open
resources:
- name: doc
  relations:
  - name: admin
    manages: [reader]
  - name: reader
    types: [actor]
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
"#,
    );
    assert!(error.contains(&untyped("doc.admin")), "{error}");
    assert!(!error.contains("hierarchy"), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.typed_relations")]
fn a_finalizer_without_types_is_refused() {
    let error = refusal(&NOTE.replace(
        "  - name: finalizer\n    types: [actor]\n",
        "  - name: finalizer\n",
    ));
    assert!(error.contains(&untyped("note.finalizer")), "{error}");
}
