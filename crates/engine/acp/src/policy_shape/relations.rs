use std::collections::{BTreeMap, BTreeSet};

use super::node::Node;
use super::subject_type::{subject_types, SubjectType};
use crate::policy_yaml::{ParsedPolicy, PolicyRelation};

/// What one or more revisions say about one relation: who manages it and
/// which subjects it accepts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationFacts {
    pub managers: BTreeSet<String>,
    /// `None`: some revision declares no `types`, so any subject.
    pub types: Option<BTreeSet<SubjectType>>,
}

impl RelationFacts {
    fn join(&mut self, other: Self) {
        self.managers.extend(other.managers);
        self.types = match (self.types.take(), other.types) {
            (Some(mut mine), Some(theirs)) => {
                mine.extend(theirs);
                Some(mine)
            }
            _ => None,
        };
    }
}

/// Every declared relation of a policy, the `actor` section's included, or
/// of several revisions joined.
#[derive(Clone, Debug, Default)]
pub struct Relations(pub BTreeMap<Node, RelationFacts>);

impl Relations {
    pub fn of(policy: &ParsedPolicy) -> Self {
        let mut relations = BTreeMap::new();
        for (resource, declared) in declared_relations(policy) {
            for relation in declared {
                let managers = declared
                    .iter()
                    .filter(|r| r.manages.contains(&relation.name))
                    .map(|r| r.name.clone())
                    .collect();
                relations.insert(
                    Node::new(resource, &relation.name),
                    RelationFacts {
                        managers,
                        types: subject_types(relation),
                    },
                );
            }
        }
        Self(relations)
    }

    /// Several revisions taken together: a relation is managed by every
    /// relation that manages it in any of them, and accepts every subject any
    /// of them lets it accept.
    pub fn join(&mut self, other: Self) {
        for (node, facts) in other.0 {
            match self.0.get_mut(&node) {
                Some(mine) => mine.join(facts),
                None => {
                    self.0.insert(node, facts);
                }
            }
        }
    }

    pub fn get(&self, node: &Node) -> Option<&RelationFacts> {
        self.0.get(node)
    }
}

/// Each resource's declared relations, then the `actor` section's.
pub fn declared_relations(policy: &ParsedPolicy) -> Vec<(&str, &[PolicyRelation])> {
    policy
        .resources
        .iter()
        .map(|resource| (resource.name.as_str(), resource.relations.as_slice()))
        .chain([("actor", policy.actor.relations.as_slice())])
        .collect()
}
