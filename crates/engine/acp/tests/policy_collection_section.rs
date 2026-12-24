//! The `collection` section of a policy resource: parsed, kept in the
//! policy's record, and invisible to policies without it.

use acp::policy_text::checked;
use acp::{validate_relation_binding, DacPolicy};

const WITHOUT: &str = r#"
name: library
resources:
  - name: author
    relations:
      - name: publisher
        types: [actor]
    permissions:
      - name: publish
        expr: publisher
      - name: read
      - name: share
      - name: decrypt
      - name: finalize
      - name: update
      - name: delete
  - name: book
    relations:
      - name: author
        types: [author]
      - name: editor
        types: [actor]
      - name: coauthor
        types: [author, actor]
    permissions:
      - name: read
        expr: author->publish
      - name: share
        expr: author->publish
      - name: decrypt
        expr: author->publish
      - name: finalize
      - name: update
      - name: delete
"#;

fn with_create(create: &str) -> String {
    format!("{WITHOUT}    collection:\n      create: {create}\n")
}

fn built(yaml: &str) -> DacPolicy {
    checked(yaml).unwrap();
    DacPolicy::from_text("library", yaml).unwrap()
}

#[test]
fn a_policy_without_the_section_parses_as_before() {
    let parsed = checked(WITHOUT).unwrap();
    assert!(parsed
        .resources
        .iter()
        .all(|resource| resource.collection.is_empty()));
    let policy = built(WITHOUT);
    assert!(!policy.create_gated("book"));
    assert!(!policy.create_gated("author"));
    let json = policy.resources_json().to_string();
    assert!(!json.contains("collection_create"), "{json}");
}

#[test]
fn the_section_is_kept_in_the_record() {
    let policy = built(&with_create("author->publish"));
    assert!(policy.create_gated("book"));
    assert!(!policy.create_gated("author"));
    let json = policy.resources_json().to_string();
    assert!(
        json.contains(r#""collection_create":"author->publish""#),
        "{json}"
    );
}

#[test]
fn an_explicit_anyone_is_kept_and_not_gated() {
    let policy = built(&with_create(r#""*""#));
    assert!(!policy.create_gated("book"));
    let json = policy.resources_json().to_string();
    assert!(json.contains(r#""collection_create":"*""#), "{json}");
}

#[test]
fn an_empty_section_is_no_create() {
    let yaml = format!("{WITHOUT}    collection: {{}}\n");
    assert!(!built(&yaml).create_gated("book"));
}

#[test]
fn a_relation_binding_needs_a_declared_relation_of_exactly_the_target_resource() {
    let policy = built(WITHOUT);
    validate_relation_binding(&policy, "book", "author", "author").unwrap();

    let refused = |relation: &str, target: &str| {
        validate_relation_binding(&policy, "book", relation, target)
            .unwrap_err()
            .to_string()
    };
    assert!(refused("missing", "author").contains("relation does not exist on the resource"));
    assert!(refused("read", "author").contains("relation does not exist on the resource"));
    assert!(refused("owner", "author").contains("the owner relation cannot be bound"));
    for (relation, target) in [
        ("editor", "author"),
        ("coauthor", "author"),
        ("author", "book"),
    ] {
        assert!(
            refused(relation, target)
                .contains("relation types must be exactly the related collection's resource"),
            "{relation} -> {target}"
        );
    }
}
