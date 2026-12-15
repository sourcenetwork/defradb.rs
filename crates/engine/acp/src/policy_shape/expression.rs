use relationship_log::CreateExpr;
use zanzibar::RelationExpression;

use super::error::{CreateKind, Rejection, ShapeError, Why};
use super::node::Node;
use super::subject_type::{subject_types, SubjectType};
use crate::policy_yaml::{ParsedPolicy, PolicyResource};

/// The relations a permission reads, when it is a union of relations of its
/// own resource: what `finalize` and a permission a `create` arrow reads must
/// be. An empty expression is the owner's alone and reads none.
pub fn union_relations(
    resource: &PolicyResource,
    permission: &str,
) -> Result<Vec<String>, ShapeError> {
    let node = Node::new(&resource.name, permission);
    let Some(declared) = resource.get_permission(permission) else {
        return Ok(Vec::new());
    };
    if declared.expr.trim().is_empty() {
        return Ok(Vec::new());
    }
    let expression =
        RelationExpression::parse(&declared.expr).map_err(|e| Rejection::PermissionSyntax {
            permission: node.clone(),
            error: e.to_string(),
        })?;
    let mut relations = Vec::new();
    collect_union(resource, &expression, &mut relations).map_err(|why| Rejection::NotUnion {
        permission: node,
        why,
    })?;
    Ok(relations)
}

fn collect_union(
    resource: &PolicyResource,
    expression: &RelationExpression,
    out: &mut Vec<String>,
) -> Result<(), Why> {
    match expression {
        RelationExpression::ComputedUserset { relation } => {
            out.push(term_relation(resource, relation)?);
            Ok(())
        }
        RelationExpression::Union(parts) => parts
            .iter()
            .try_for_each(|part| collect_union(resource, part, out)),
        RelationExpression::Intersection(_) => Err(Why::Intersection),
        RelationExpression::Difference { .. } => Err(Why::Difference),
        RelationExpression::TupleToUserset {
            tuple_relation,
            computed_relation,
        } => Err(Why::Arrow {
            link: tuple_relation.clone(),
            permission: computed_relation.clone(),
        }),
        _ => Err(Why::This),
    }
}

/// `name` as a relation term: a relation the resource declares, not `owner`
/// and not a permission.
fn term_relation(resource: &PolicyResource, name: &str) -> Result<String, Why> {
    if name == "owner" {
        Err(Why::Owner)
    } else if resource.has_relation(name) {
        Ok(name.to_owned())
    } else if resource.has_permission(name) {
        Err(Why::Permission(name.to_owned()))
    } else {
        Err(Why::Unknown {
            name: name.to_owned(),
            resource: resource.name.clone(),
        })
    }
}

/// A `create` or `weak_create` text, checked: a union or intersection of
/// relations of `resource` and arrows through a relation that names exactly
/// one resource to a permission of it that is a union of relations.
pub fn create_expr(
    policy: &ParsedPolicy,
    resource: &PolicyResource,
    kind: CreateKind,
    text: &str,
) -> Result<CreateExpr, ShapeError> {
    let expression = RelationExpression::parse(text).map_err(|error| Rejection::CreateSyntax {
        kind,
        resource: resource.name.clone(),
        error: error.to_string(),
    })?;
    convert(policy, resource, &expression).map_err(|failure| match failure {
        Failure::Shape(why) => Rejection::CreateShape {
            kind,
            resource: resource.name.clone(),
            why,
        }
        .into(),
        Failure::Permission(error) => error,
    })
}

enum Failure {
    Shape(Why),
    Permission(ShapeError),
}

fn convert(
    policy: &ParsedPolicy,
    resource: &PolicyResource,
    expression: &RelationExpression,
) -> Result<CreateExpr, Failure> {
    let terms = |parts: &[RelationExpression]| {
        parts
            .iter()
            .map(|part| convert(policy, resource, part))
            .collect::<Result<Vec<_>, _>>()
    };
    match expression {
        RelationExpression::ComputedUserset { relation } => term_relation(resource, relation)
            .map(CreateExpr::Relation)
            .map_err(Failure::Shape),
        RelationExpression::TupleToUserset {
            tuple_relation,
            computed_relation,
        } => {
            arrow(policy, resource, tuple_relation, computed_relation)?;
            Ok(CreateExpr::arrow(tuple_relation, computed_relation))
        }
        RelationExpression::Union(parts) => Ok(CreateExpr::Union(terms(parts)?)),
        RelationExpression::Intersection(parts) => Ok(CreateExpr::Intersection(terms(parts)?)),
        RelationExpression::Difference { .. } => Err(Failure::Shape(Why::Difference)),
        _ => Err(Failure::Shape(Why::This)),
    }
}

/// Check `link->permission`.
fn arrow(
    policy: &ParsedPolicy,
    resource: &PolicyResource,
    link: &str,
    permission: &str,
) -> Result<(), Failure> {
    let shape = Failure::Shape;
    let Some(declared) = resource.get_relation(link) else {
        return Err(shape(Why::ArrowLink {
            link: link.to_owned(),
            permission: permission.to_owned(),
            resource: resource.name.clone(),
        }));
    };
    let target = linked_resource(declared).and_then(|name| policy.find_resource(&name));
    let Some(target) = target else {
        return Err(shape(Why::ArrowTypes {
            link: link.to_owned(),
            permission: permission.to_owned(),
            resource: resource.name.clone(),
        }));
    };
    if !target.has_permission(permission) {
        return Err(shape(Why::ArrowPermission {
            link: link.to_owned(),
            permission: permission.to_owned(),
            target: target.name.clone(),
        }));
    }
    union_relations(target, permission).map_err(Failure::Permission)?;
    Ok(())
}

/// The one resource a relation's `types` name, when they name exactly one
/// bare resource: the relation a field bound with `@policy(relation:)` sets.
pub fn linked_resource(relation: &crate::policy_yaml::PolicyRelation) -> Option<String> {
    let types = subject_types(relation)?;
    let mut types = types.into_iter();
    match (types.next(), types.next()) {
        (Some(SubjectType::Object(target)), None) => Some(target),
        _ => None,
    }
}
