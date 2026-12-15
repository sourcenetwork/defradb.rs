use std::collections::BTreeSet;

use relationship_log::{RelationRules, ResourceRules, Revision};

use super::check_policy;
use super::error::{Rejection, ShapeError};
use super::expression::union_relations;
use super::node::Node;
use super::relations::Relations;
use super::shapes::Shapes;
use super::subject_type::SubjectType;
use crate::policy_yaml::ParsedPolicy;

/// The management graph of a policy revision, as the relationship log reads
/// it: per resource, who manages each relation, which subjects it accepts,
/// whether it is an authority relation, the permissions `create` and
/// `weak_create` arrows read, and the two creation permissions.
///
/// The policy is checked first. A bare resource in `types` becomes the
/// userset `(resource, "")`, which no membership follows; a relation without
/// `types` accepts actors and a userset of every relation of the policy. A
/// userset of a permission cannot be followed by the log and is refused.
/// The `actor` section's relations are not objects of the log and are left
/// out.
pub fn management_revision(policy: &ParsedPolicy) -> Result<Revision, ShapeError> {
    check_policy(policy)?;
    let shapes = Shapes::of(policy)?;
    let authority = shapes.authority(policy)?;
    let arrow_permissions = shapes.arrow_permissions(policy);
    let relations = Relations::of(policy);
    let every_relation: BTreeSet<(String, String)> = relations
        .0
        .keys()
        .map(|node| (node.resource.clone(), node.name.clone()))
        .collect();
    let mut revision = Revision::new();
    for resource in &policy.resources {
        let shape = &shapes.0[&resource.name];
        let mut rules = ResourceRules {
            create: shape.create.clone(),
            weak_create: shape.weak_create.clone(),
            ..ResourceRules::default()
        };
        for declared in &resource.relations {
            let node = Node::new(&resource.name, &declared.name);
            let facts = &relations.0[&node];
            let mut relation = RelationRules {
                managed_by: facts.managers.iter().cloned().collect(),
                authority: authority.contains_key(&node),
                ..RelationRules::default()
            };
            match &facts.types {
                None => {
                    relation.accepts_actor = true;
                    relation.usersets = every_relation.iter().cloned().collect();
                    for target in &policy.resources {
                        relation.usersets.push((target.name.clone(), String::new()));
                    }
                }
                Some(types) => {
                    for ty in types {
                        match ty {
                            SubjectType::Actor => relation.accepts_actor = true,
                            SubjectType::Object(target) => {
                                relation.usersets.push((target.clone(), String::new()))
                            }
                            SubjectType::Userset(target, name) => {
                                if !every_relation.contains(&(target.clone(), name.clone())) {
                                    return Err(Rejection::PermissionUserset {
                                        relation: node,
                                        found: ty.text(),
                                    }
                                    .into());
                                }
                                relation.usersets.push((target.clone(), name.clone()));
                            }
                        }
                    }
                }
            }
            rules.relations.insert(declared.name.clone(), relation);
        }
        for (target, permission) in &arrow_permissions {
            if *target == resource.name {
                rules
                    .permissions
                    .insert(permission.clone(), union_relations(resource, permission)?);
            }
        }
        revision.resources.insert(resource.name.clone(), rules);
    }
    Ok(revision)
}
