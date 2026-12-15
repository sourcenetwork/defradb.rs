use super::error::{Rejection, ShapeError};
use super::node::Node;
use super::relations::declared_relations;

/// Every declared relation names the subjects it accepts: a document policy
/// has no relation that takes anything.
pub fn check_types(policy: &crate::policy_yaml::ParsedPolicy) -> Result<(), ShapeError> {
    for (resource, relations) in declared_relations(policy) {
        if let Some(untyped) = relations.iter().find(|relation| relation.types.is_empty()) {
            return Err(Rejection::Untyped(Node::new(resource, &untyped.name)).into());
        }
    }
    Ok(())
}
