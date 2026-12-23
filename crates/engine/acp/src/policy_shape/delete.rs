use super::{Rejection, ShapeError};
use crate::policy_yaml::ParsedPolicy;

/// Whether `expr` is a `delete` expression a document policy may carry:
/// none. Only a document's owner deletes it, so `delete` grants nothing to
/// anyone else, and `owner` is reserved in every expression.
pub fn delete_expression_allowed(expr: &str) -> bool {
    expr.trim().is_empty()
}

/// Refuse a resource whose `delete` permission has an expression.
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
