use std::collections::{BTreeMap, BTreeSet, VecDeque};

use zanzibar::RelationExpression;

use super::error::{Rejection, ShapeError};
use super::node::{EdgeKind, Node, Path, Step};
use super::relations::Relations;
use super::subject_type::SubjectType;
use crate::policy_yaml::ParsedPolicy;

/// `read` reads these as well: whoever may update or finalize may read.
pub const IMPLIED_BY_READ: [&str; 2] = ["update", "finalize"];

/// The management graph of a policy, or of several revisions joined: an
/// edge from a relation to each relation that manages it and to each userset
/// it accepts, and from a permission to each name its expression reads.
#[derive(Clone, Debug, Default)]
pub struct Graph {
    edges: BTreeMap<Node, BTreeSet<(Node, EdgeKind)>>,
}

impl Graph {
    pub fn of(policy: &ParsedPolicy) -> Result<Self, ShapeError> {
        let mut graph = Self::default();
        let everything = every_node(policy);
        for (node, facts) in Relations::of(policy).0 {
            for manager in &facts.managers {
                graph.add(
                    &node,
                    Node::new(&node.resource, manager),
                    EdgeKind::ManagedBy,
                );
            }
            match &facts.types {
                None => {
                    for target in &everything {
                        graph.add(&node, target.clone(), EdgeKind::Accepts);
                    }
                }
                Some(types) => {
                    for ty in types {
                        if let SubjectType::Userset(resource, relation) = ty {
                            graph.add(&node, Node::new(resource, relation), EdgeKind::Accepts);
                        }
                    }
                }
            }
        }
        for resource in &policy.resources {
            for permission in &resource.permissions {
                let node = Node::new(&resource.name, &permission.name);
                if !permission.expr.trim().is_empty() {
                    let expression = RelationExpression::parse(&permission.expr).map_err(|e| {
                        Rejection::PermissionSyntax {
                            permission: node.clone(),
                            error: e.to_string(),
                        }
                    })?;
                    graph.reads(policy, &node, &expression, &everything);
                }
                if permission.name == "read" {
                    for implied in IMPLIED_BY_READ {
                        if resource.has_permission(implied) {
                            graph.add(&node, Node::new(&resource.name, implied), EdgeKind::Reads);
                        }
                    }
                }
            }
        }
        Ok(graph)
    }

    /// Add every edge of `other`.
    pub fn join(&mut self, other: Self) {
        for (from, edges) in other.edges {
            self.edges.entry(from).or_default().extend(edges);
        }
    }

    /// A path from a relation, through a relation that manages it, back to
    /// itself: the first in node order, and the shortest from that manager.
    pub fn cycle(&self) -> Option<Path> {
        for (managed, edges) in &self.edges {
            for (manager, kind) in edges {
                if *kind != EdgeKind::ManagedBy {
                    continue;
                }
                if let Some(rest) = self.path(manager, managed) {
                    let mut steps = vec![Step {
                        from: managed.clone(),
                        kind: EdgeKind::ManagedBy,
                        to: manager.clone(),
                    }];
                    steps.extend(rest);
                    return Some(Path(steps));
                }
            }
        }
        None
    }

    fn path(&self, start: &Node, goal: &Node) -> Option<Vec<Step>> {
        let mut came_from: BTreeMap<&Node, (&Node, EdgeKind)> = BTreeMap::new();
        let mut queue = VecDeque::from([start]);
        let mut seen = BTreeSet::from([start]);
        while let Some(at) = queue.pop_front() {
            for (next, kind) in self.edges.get(at).into_iter().flatten() {
                if !seen.insert(next) {
                    continue;
                }
                came_from.insert(next, (at, *kind));
                if next == goal {
                    let mut steps = Vec::new();
                    let mut cursor = next;
                    while let Some(&(previous, kind)) = came_from.get(cursor) {
                        steps.push(Step {
                            from: previous.clone(),
                            kind,
                            to: cursor.clone(),
                        });
                        cursor = previous;
                    }
                    steps.reverse();
                    return Some(steps);
                }
                queue.push_back(next);
            }
        }
        None
    }

    fn add(&mut self, from: &Node, to: Node, kind: EdgeKind) {
        self.edges
            .entry(from.clone())
            .or_default()
            .insert((to, kind));
    }

    fn reads(
        &mut self,
        policy: &ParsedPolicy,
        from: &Node,
        expression: &RelationExpression,
        everything: &BTreeSet<Node>,
    ) {
        match expression {
            RelationExpression::ComputedUserset { relation } => {
                self.add(from, Node::new(&from.resource, relation), EdgeKind::Reads);
            }
            RelationExpression::TupleToUserset {
                tuple_relation,
                computed_relation,
            } => {
                self.add(
                    from,
                    Node::new(&from.resource, tuple_relation),
                    EdgeKind::Reads,
                );
                for target in arrow_targets(policy, &from.resource, tuple_relation) {
                    let to = Node::new(target, computed_relation);
                    if everything.contains(&to) {
                        self.add(from, to, EdgeKind::Reads);
                    }
                }
            }
            RelationExpression::Union(parts) | RelationExpression::Intersection(parts) => {
                for part in parts {
                    self.reads(policy, from, part, everything);
                }
            }
            RelationExpression::Difference { base, subtract } => {
                self.reads(policy, from, base, everything);
                self.reads(policy, from, subtract, everything);
            }
            _ => {}
        }
    }
}

/// The resources an arrow through `relation` of `resource` can land on:
/// every resource its `types` name, or every resource when it has none.
fn arrow_targets(policy: &ParsedPolicy, resource: &str, relation: &str) -> BTreeSet<String> {
    let declared = policy
        .find_resource(resource)
        .and_then(|resource| resource.get_relation(relation));
    let all = || policy.resources.iter().map(|r| r.name.clone()).collect();
    let Some(declared) = declared else {
        return BTreeSet::new();
    };
    match super::subject_type::subject_types(declared) {
        None => all(),
        Some(types) => types
            .into_iter()
            .filter_map(|ty| match ty {
                SubjectType::Actor => None,
                SubjectType::Object(target) | SubjectType::Userset(target, _) => Some(target),
            })
            .collect(),
    }
}

/// Every relation and permission of the policy, `owner` aside.
fn every_node(policy: &ParsedPolicy) -> BTreeSet<Node> {
    let mut nodes: BTreeSet<Node> = Relations::of(policy).0.into_keys().collect();
    for resource in &policy.resources {
        for permission in &resource.permissions {
            nodes.insert(Node::new(&resource.name, &permission.name));
        }
    }
    nodes
}
