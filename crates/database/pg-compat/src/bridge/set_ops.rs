use sqlparser::ast::{Expr, SelectItem, SetExpr};

use crate::error::PgCompatError;

use super::{SetOp, SqlStatement};

// Set operands currently retain only GraphQL text, not typed result slots.
// Neither Describe nor Execute may promise an unconverted column instead.
pub(super) fn check_operand_casts(body: &SetExpr) -> crate::Result<()> {
    let SetExpr::SetOperation { left, right, .. } = body else {
        return Ok(());
    };
    for arm in [left, right] {
        let mut inner = arm.as_ref();
        while let SetExpr::Query(query) = inner {
            inner = &query.body;
        }
        if let SetExpr::Select(select) = inner {
            if !select.from.is_empty()
                && select.projection.iter().any(|item| match item {
                    SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                        matches!(super::expr::peel_nested(expr), Expr::Cast { .. })
                    }
                    _ => false,
                })
            {
                return Err(PgCompatError::UnsupportedSql(
                    "projected cast in set operation".into(),
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn translate_set_operation(
    body: &SetExpr,
    query: &sqlparser::ast::Query,
) -> Result<SqlStatement, PgCompatError> {
    check_operand_casts(body)?;
    match body {
        SetExpr::SetOperation {
            op,
            set_quantifier,
            left,
            right,
        } => {
            let set_op = match op {
                sqlparser::ast::SetOperator::Union => {
                    if matches!(
                        set_quantifier,
                        sqlparser::ast::SetQuantifier::All
                            | sqlparser::ast::SetQuantifier::AllByName
                    ) {
                        SetOp::UnionAll
                    } else {
                        SetOp::Union
                    }
                }
                sqlparser::ast::SetOperator::Intersect => SetOp::Intersect,
                sqlparser::ast::SetOperator::Except => SetOp::Except,
                _ => {
                    return Err(PgCompatError::UnsupportedSql(
                        "unsupported set operator".into(),
                    ))
                }
            };

            let left_query = wrap_in_query(left, query);
            let right_query = wrap_in_query(right, query);

            Ok(SqlStatement::SetOperation {
                left_query: Box::new(left_query),
                right_query: Box::new(right_query),
                op: set_op,
            })
        }
        _ => Err(PgCompatError::UnsupportedSql(
            "expected set operation".into(),
        )),
    }
}

/// Describe and Execute must reject the same unsupported operands before
/// returning a header or reading either side.
pub(crate) fn operands(
    left: &sqlparser::ast::Query,
    right: &sqlparser::ast::Query,
) -> crate::Result<(String, String)> {
    if super::join::involves_join(&left.body) || super::join::involves_join(&right.body) {
        return Err(PgCompatError::UnsupportedSetOperand);
    }
    let left = super::dml::translate_query(left, None)?;
    let right = super::dml::translate_query(right, None)?;
    match (left, right) {
        (SqlStatement::Query { graphql: left, .. }, SqlStatement::Query { graphql: right, .. }) => {
            Ok((left, right))
        }
        _ => Err(PgCompatError::UnsupportedSetOperand),
    }
}

pub(super) fn wrap_in_query(
    set_expr: &SetExpr,
    _parent: &sqlparser::ast::Query,
) -> sqlparser::ast::Query {
    sqlparser::ast::Query {
        with: None,
        body: Box::new(set_expr.clone()),
        order_by: None,
        limit: None,
        limit_by: vec![],
        offset: None,
        fetch: None,
        locks: vec![],
        for_clause: None,
        settings: None,
        format_clause: None,
    }
}
