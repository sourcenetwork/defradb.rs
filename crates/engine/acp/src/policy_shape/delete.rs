use super::{Rejection, ShapeError};
use crate::policy_yaml::ParsedPolicy;

/// Whether `expr` is a `delete` expression a document policy may carry: none,
/// or `owner`, which the discretionary transform makes the same thing. Only a
/// document's owner deletes it, so `delete` grants nothing to anyone else.
pub fn delete_expression_allowed(expr: &str) -> bool {
    matches!(expr.trim(), "" | "owner")
}

/// Refuse a resource whose `delete` permission names anyone but the owner.
pub(super) fn check_delete(policy: &ParsedPolicy) -> Result<(), ShapeError> {
    for resource in &policy.resources {
        let Some(delete) = resource.get_permission("delete") else {
            continue;
        };
        if !delete_expression_allowed(&delete.expr) {
            return Err(Rejection::DeleteExpression {
                resource: resource.name.clone(),
                expr: delete.expr.trim().to_owned(),
            }
            .into());
        }
    }
    Ok(())
}
