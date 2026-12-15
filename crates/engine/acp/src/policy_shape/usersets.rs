use std::collections::BTreeSet;

use super::error::{Rejection, ShapeError};
use super::relations::Relations;
use super::subject_type::SubjectType;
use crate::policy_yaml::ParsedPolicy;

/// Every userset a relation accepts names a relation of its resource, or
/// `owner`: the relationship log cannot follow a userset of a permission.
pub fn check_usersets(policy: &ParsedPolicy) -> Result<(), ShapeError> {
    let relations = Relations::of(policy);
    let declared: BTreeSet<(&str, &str)> = relations
        .0
        .keys()
        .map(|node| (node.resource.as_str(), node.name.as_str()))
        .collect();
    for (node, facts) in &relations.0 {
        for ty in &facts.types {
            if let SubjectType::Userset(target, name) = ty {
                if name != relationship_log::OWNER
                    && !declared.contains(&(target.as_str(), name.as_str()))
                {
                    return Err(Rejection::PermissionUserset {
                        relation: node.clone(),
                        found: ty.text(),
                    }
                    .into());
                }
            }
        }
    }
    Ok(())
}
