use sqlparser::ast::{GroupByExpr, Query, Select, SetExpr, SetOperator, SetQuantifier};

use crate::error::PgCompatError;

use super::{aggregate, join, SetOp};

pub(super) fn split(body: &SetExpr) -> crate::Result<(Box<Query>, Box<Query>, SetOp)> {
    if join::involves_join(body) {
        return Err(PgCompatError::UnsupportedSetOperand);
    }
    match body {
        SetExpr::SetOperation {
            op,
            set_quantifier,
            left,
            right,
        } => {
            // BY NAME and multiset difference/intersection cannot use positional
            // distinct-row semantics. Do not quietly run a different operator.
            let set_op = match (op, set_quantifier) {
                (SetOperator::Union, SetQuantifier::All) => SetOp::UnionAll,
                (SetOperator::Union, SetQuantifier::None | SetQuantifier::Distinct) => SetOp::Union,
                (SetOperator::Intersect, SetQuantifier::None | SetQuantifier::Distinct) => {
                    SetOp::Intersect
                }
                (SetOperator::Except, SetQuantifier::None | SetQuantifier::Distinct) => {
                    SetOp::Except
                }
                _ => {
                    return Err(PgCompatError::UnsupportedSql(
                        "unsupported set operator".into(),
                    ))
                }
            };

            Ok((wrap_in_query(left), wrap_in_query(right), set_op))
        }
        _ => Err(PgCompatError::UnsupportedSql(
            "expected set operation".into(),
        )),
    }
}

/// Only a plain table SELECT can supply documents for positional projection.
pub(crate) fn operand(mut query: &Query) -> crate::Result<(&Query, &Select)> {
    while let SetExpr::Query(inner) = query.body.as_ref() {
        query = inner;
    }
    let SetExpr::Select(select) = query.body.as_ref() else {
        return Err(PgCompatError::UnsupportedSetOperand);
    };
    if select.from.len() != 1
        || select.distinct.is_some()
        || aggregate::is_aggregate_query(select)
        || select.having.is_some()
        || !matches!(&select.group_by, GroupByExpr::Expressions(keys, _) if keys.is_empty())
    {
        return Err(PgCompatError::UnsupportedSetOperand);
    }
    Ok((query, select))
}

fn wrap_in_query(set_expr: &SetExpr) -> Box<Query> {
    Box::new(Query {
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
    })
}
