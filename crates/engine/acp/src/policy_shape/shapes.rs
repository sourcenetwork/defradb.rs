use std::collections::{BTreeMap, BTreeSet};

use relationship_log::{CreateExpr, CreateRule};

use super::error::{CreateKind, Reader, Rejection, ShapeError};
use super::expression::{create_expr, linked_resource, union_relations};
use super::node::Node;
use crate::policy_yaml::ParsedPolicy;

/// The finality-bearing parts of one resource, checked (constraint 4).
#[derive(Clone, Debug)]
pub struct ResourceShape {
    /// The relations `finalize` reads; empty when only the owner finalizes.
    pub finalize: Vec<String>,
    pub create: CreateRule,
    pub weak_create: Option<CreateExpr>,
}

/// Every resource's [`ResourceShape`], by resource name.
#[derive(Clone, Debug)]
pub struct Shapes(pub BTreeMap<String, ResourceShape>);

impl Shapes {
    pub fn of(policy: &ParsedPolicy) -> Result<Self, ShapeError> {
        let mut shapes = BTreeMap::new();
        for resource in &policy.resources {
            let finalize = union_relations(resource, "finalize")?;
            let create = match resource.collection_create().map(str::trim) {
                None | Some("*") => CreateRule::Anyone,
                Some(text) => {
                    CreateRule::Expr(create_expr(policy, resource, CreateKind::Strong, text)?)
                }
            };
            let weak_create = match resource.collection_weak_create().map(str::trim) {
                None => None,
                Some("") => return Err(Rejection::WeakCreateEmpty(resource.name.clone()).into()),
                Some("*") => return Err(Rejection::WeakCreateAnyone(resource.name.clone()).into()),
                Some(text) => Some(create_expr(policy, resource, CreateKind::Weak, text)?),
            };
            shapes.insert(
                resource.name.clone(),
                ResourceShape {
                    finalize,
                    create,
                    weak_create,
                },
            );
        }
        Ok(Self(shapes))
    }

    /// Every authority relation, with the first finality permission (in
    /// resource order) that reads it: the relations of `finalize`, the
    /// relation terms of `create`, and the relations of each permission a
    /// `create` arrow reads.
    pub fn authority(&self, policy: &ParsedPolicy) -> Result<BTreeMap<Node, Reader>, ShapeError> {
        let mut authority = BTreeMap::new();
        for (resource, shape) in &self.0 {
            for relation in &shape.finalize {
                authority
                    .entry(Node::new(resource, relation))
                    .or_insert_with(|| Reader::Finalize {
                        resource: resource.clone(),
                    });
            }
            let CreateRule::Expr(create) = &shape.create else {
                continue;
            };
            for relation in relation_terms(create) {
                authority
                    .entry(Node::new(resource, relation))
                    .or_insert_with(|| Reader::Create {
                        resource: resource.clone(),
                    });
            }
            for (target, permission) in arrow_reads(policy, resource, create) {
                let declared = policy
                    .find_resource(&target)
                    .ok_or_else(|| missing(&target, &permission))?;
                for relation in union_relations(declared, &permission)? {
                    authority
                        .entry(Node::new(&target, relation))
                        .or_insert_with(|| Reader::Arrow {
                            permission: Node::new(&target, &permission),
                            resource: resource.clone(),
                        });
                }
            }
        }
        Ok(authority)
    }

    /// Every (resource, permission) a `create` or `weak_create` arrow reads.
    pub fn arrow_permissions(&self, policy: &ParsedPolicy) -> BTreeSet<(String, String)> {
        let mut read = BTreeSet::new();
        for (resource, shape) in &self.0 {
            let strong = match &shape.create {
                CreateRule::Expr(create) => Some(create),
                CreateRule::Anyone => None,
            };
            for expr in strong.into_iter().chain(&shape.weak_create) {
                read.extend(arrow_reads(policy, resource, expr));
            }
        }
        read
    }
}

fn missing(target: &str, permission: &str) -> ShapeError {
    Rejection::PermissionSyntax {
        permission: Node::new(target, permission),
        error: "the resource does not exist".to_owned(),
    }
    .into()
}

fn relation_terms(expr: &CreateExpr) -> Vec<&str> {
    match expr {
        CreateExpr::Relation(relation) => vec![relation.as_str()],
        CreateExpr::Arrow { .. } => Vec::new(),
        CreateExpr::Union(terms) | CreateExpr::Intersection(terms) => {
            terms.iter().flat_map(relation_terms).collect()
        }
    }
}

/// The (linked resource, permission) each arrow of `expr` reads.
fn arrow_reads(policy: &ParsedPolicy, resource: &str, expr: &CreateExpr) -> Vec<(String, String)> {
    match expr {
        CreateExpr::Relation(_) => Vec::new(),
        CreateExpr::Arrow { link, permission } => policy
            .find_resource(resource)
            .and_then(|resource| resource.get_relation(link))
            .and_then(linked_resource)
            .map(|target| vec![(target, permission.clone())])
            .unwrap_or_default(),
        CreateExpr::Union(terms) | CreateExpr::Intersection(terms) => terms
            .iter()
            .flat_map(|term| arrow_reads(policy, resource, term))
            .collect(),
    }
}
