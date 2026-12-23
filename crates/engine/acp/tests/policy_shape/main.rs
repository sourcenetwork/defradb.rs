//! The constraints on a DAC policy's shape, the permissions that carry
//! finality, and the management graph the relationship log reads.

mod authority;
mod delete;
mod finality;
mod hierarchy;
mod management;
mod revisions;
mod transforms;
mod typed;
mod weak_create;

use acp::policy_shape::ShapeError;
use acp::policy_yaml::{
    build_parsed_policy as build_policy, parse_policy_yaml, validate_policy_expressions,
    ParsedPolicy,
};
use acp::Policy;

pub fn parsed(yaml: &str) -> ParsedPolicy {
    parse_policy_yaml(yaml).unwrap()
}

/// Add `yaml` as the DAC path does, up to the stored policy.
pub fn publish(yaml: &str) -> Result<Policy, String> {
    let parsed = parsed(yaml);
    validate_policy_expressions(&parsed).map_err(|e| e.to_string())?;
    build_policy(&parsed, 1).map_err(|e| e.to_string())
}

/// The refusal of `yaml`, which must be refused.
pub fn refusal(yaml: &str) -> String {
    match publish(yaml) {
        Ok(_) => panic!("accepted:\n{yaml}"),
        Err(error) => error,
    }
}

pub fn accepted(yaml: &str) {
    if let Err(error) = publish(yaml) {
        panic!("refused with {error}:\n{yaml}");
    }
}

pub fn text(error: ShapeError) -> String {
    error.to_string()
}

/// The example of the design: a note with managers, writers and finalizers.
pub const NOTE: &str = r#"
name: notes
resources:
- name: group
  relations:
  - name: member
    types: [actor]
  permissions:
  - name: read
  - name: update
  - name: delete
- name: note
  relations:
  - name: admin
    types: [actor]
    manages: [writer, reader]
  - name: writer
    types: [actor, group->member]
  - name: reader
    types: [actor, group->member]
  - name: finalizer
    types: [actor]
  permissions:
  - name: read
    expr: reader + writer + admin
  - name: update
    expr: writer + admin
  - name: delete
  - name: finalize
    expr: finalizer
"#;

/// Books created through the author they name: `create: author->publish`.
pub const LIBRARY: &str = r#"
name: library
resources:
- name: author
  relations:
  - name: publisher
    types: [actor]
  - name: editor
    types: [actor]
    manages: [contributor]
  - name: contributor
    types: [actor]
  permissions:
  - name: publish
    expr: publisher
  - name: contribute
    expr: contributor + publisher
  - name: read
  - name: update
  - name: delete
- name: book
  relations:
  - name: author
    types: [author]
  - name: creator
    types: [actor]
  permissions:
  - name: read
    expr: author->publish
  - name: update
  - name: delete
  collection:
    create: author->publish
"#;
