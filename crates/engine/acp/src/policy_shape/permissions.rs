use relationship_log::PermissionExpr;
use zanzibar::RelationExpression;

use crate::policy_yaml::PolicyResource;

/// Every permission of `resource` as the judging of a document's blocks
/// reads it: a term naming another permission is replaced by that
/// permission's expression, and an empty expression is the owner's alone.
/// A term the judging cannot read (`_this`, a fixed target) is held by
/// nobody.
pub fn permission_exprs(resource: &PolicyResource) -> Vec<(String, PermissionExpr)> {
    resource
        .permissions
        .iter()
        .map(|permission| {
            let expr = expression(resource, &permission.name, &mut Vec::new());
            (permission.name.clone(), expr)
        })
        .collect()
}

fn nobody() -> PermissionExpr {
    PermissionExpr::Union(Vec::new())
}

fn expression(resource: &PolicyResource, name: &str, path: &mut Vec<String>) -> PermissionExpr {
    let Some(declared) = resource.get_permission(name) else {
        return nobody();
    };
    if declared.expr.trim().is_empty() || path.iter().any(|seen| seen == name) {
        return nobody();
    }
    let Ok(parsed) = RelationExpression::parse(&declared.expr) else {
        return nobody();
    };
    path.push(name.to_owned());
    let converted = convert(resource, &parsed, path);
    path.pop();
    converted
}

fn convert(
    resource: &PolicyResource,
    parsed: &RelationExpression,
    path: &mut Vec<String>,
) -> PermissionExpr {
    let terms = |parts: &[RelationExpression], path: &mut Vec<String>| {
        parts
            .iter()
            .map(|part| convert(resource, part, path))
            .collect()
    };
    match parsed {
        RelationExpression::ComputedUserset { relation } => {
            if resource.has_permission(relation) && !resource.has_relation(relation) {
                expression(resource, relation, path)
            } else {
                PermissionExpr::relation(relation.clone())
            }
        }
        RelationExpression::TupleToUserset {
            tuple_relation,
            computed_relation,
        } => PermissionExpr::Arrow {
            link: tuple_relation.clone(),
            permission: computed_relation.clone(),
        },
        RelationExpression::Union(parts) => PermissionExpr::Union(terms(parts, path)),
        RelationExpression::Intersection(parts) => PermissionExpr::Intersection(terms(parts, path)),
        RelationExpression::Difference { base, subtract } => PermissionExpr::Difference(
            Box::new(convert(resource, base, path)),
            Box::new(convert(resource, subtract, path)),
        ),
        _ => nobody(),
    }
}
