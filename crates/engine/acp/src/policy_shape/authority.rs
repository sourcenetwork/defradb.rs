use std::collections::BTreeMap;

use super::error::{Reader, Rejection, ShapeError};
use super::node::Node;
use super::relations::Relations;
use super::subject_type::SubjectType;

/// Constraint 3: each authority relation is granted by the owner alone (no
/// relation manages it) and accepts only actors, or usersets of relations
/// that no relation manages and that accept only actors.
pub fn check_authority(
    relations: &Relations,
    authority: &BTreeMap<Node, Reader>,
) -> Result<(), ShapeError> {
    for (relation, reader) in authority {
        let Some(facts) = relations.get(relation) else {
            continue;
        };
        if let Some(manager) = facts.managers.iter().next() {
            return Err(Rejection::AuthorityManaged {
                relation: relation.clone(),
                reader: reader.clone(),
                manager: Node::new(&relation.resource, manager),
            }
            .into());
        }
        let Some(types) = &facts.types else {
            return Err(Rejection::AuthorityUntyped {
                relation: relation.clone(),
                reader: reader.clone(),
            }
            .into());
        };
        for ty in types {
            match ty {
                SubjectType::Actor => {}
                SubjectType::Object(_) => {
                    return Err(Rejection::AuthorityType {
                        relation: relation.clone(),
                        reader: reader.clone(),
                        found: ty.text(),
                    }
                    .into())
                }
                SubjectType::Userset(resource, name) => {
                    check_userset(relations, relation, reader, Node::new(resource, name))?
                }
            }
        }
    }
    Ok(())
}

fn check_userset(
    relations: &Relations,
    relation: &Node,
    reader: &Reader,
    target: Node,
) -> Result<(), ShapeError> {
    let found = format!("{}->{}", target.resource, target.name);
    let Some(facts) = relations.get(&target) else {
        return Err(Rejection::AuthorityType {
            relation: relation.clone(),
            reader: reader.clone(),
            found,
        }
        .into());
    };
    if let Some(manager) = facts.managers.iter().next() {
        return Err(Rejection::AuthorityUsersetManaged {
            relation: relation.clone(),
            reader: reader.clone(),
            found,
            manager: Node::new(&target.resource, manager),
            target,
        }
        .into());
    }
    let actors_only = facts
        .types
        .as_ref()
        .is_some_and(|types| types.iter().all(|ty| *ty == SubjectType::Actor));
    if !actors_only {
        return Err(Rejection::AuthorityUsersetOpen {
            relation: relation.clone(),
            reader: reader.clone(),
            found,
            target,
        }
        .into());
    }
    Ok(())
}
