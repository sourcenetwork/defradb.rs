use sqlparser::ast::{Expr, SelectItem};

use super::{
    bind::{bound_array_column, column_of, ordering_slot, row_window},
    predicates::{conjuncts, is_placeholder},
    resolved_ident,
    source::Source,
    CatalogPlan, CatalogQuery, Cell, Output,
};

/// The text a string, integer or boolean literal denotes.
fn literal_text(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value:
                sqlparser::ast::Value::SingleQuotedString(text)
                | sqlparser::ast::Value::DoubleQuotedString(text),
            ..
        }) => Some(text.clone()),
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::Number(text, _),
            ..
        }) => Some(text.clone()),
        Expr::Value(sqlparser::ast::ValueWithSpan {
            value: sqlparser::ast::Value::Boolean(value),
            ..
        }) => Some(value.to_string()),
        _ => None,
    }
}

/// postgres.js sends this on connect to learn each scalar's array type:
///
/// ```sql
/// select b.oid, b.typarray
/// from pg_catalog.pg_type a
/// left join pg_catalog.pg_type b on b.oid = a.typelem
/// where a.typcategory = 'A'
/// group by b.oid, b.typarray
/// order by b.oid
/// ```
///
/// The relation is a fixed registry, so the join is a self-join of that
/// registry keyed by `typelem`, the predicate and grouping are the statement's
/// own, and the ordering is over the projected columns. Anything that is not
/// this shape falls through to the general refusal.
pub(super) fn array_types_plan(
    query: &sqlparser::ast::Query,
    select: &sqlparser::ast::Select,
    shape_only: bool,
) -> Option<CatalogPlan> {
    // Two sources, both `pg_type`: the self-join.
    let [from] = select.from.as_slice() else {
        return None;
    };
    let [join] = from.joins.as_slice() else {
        return None;
    };
    if join.global {
        return None;
    }
    // `left join … on b.oid = a.typelem`: a left join, so an unmapped element
    // still yields its row with a null array type.
    use sqlparser::ast::{JoinConstraint, JoinOperator};
    let condition = match &join.join_operator {
        JoinOperator::Left(JoinConstraint::On(condition))
        | JoinOperator::LeftOuter(JoinConstraint::On(condition)) => condition,
        _ => return None,
    };
    let mut left = Source::from_table(&from.relation)?;
    let mut right = Source::from_table(&join.relation)?;
    if left.relation != "pg_catalog.pg_type" || right.relation != "pg_catalog.pg_type" {
        return None;
    }
    // Bind the statement's aliases, but read the producer's stable slots.
    left.slot_prefix = Some("a");
    right.slot_prefix = Some("b");
    let sources = [left, right];
    let parts = conjuncts(condition);
    let [only] = parts.as_slice() else {
        return None;
    };
    let Expr::BinaryOp {
        left: lhs,
        op: sqlparser::ast::BinaryOperator::Eq,
        right: rhs,
    } = only
    else {
        return None;
    };
    // `b.oid = a.typelem`, either side first.
    // Each operand binds against every visible input — an unqualified name
    // both own is ambiguous — and the slots must be the sides the producer
    // keys: the array's `oid` against the element's `typelem`.
    let paired = |left: &Expr, left_column: &str, right: &Expr, right_column: &str| {
        bound_array_column(left, &sources, left_column)
            .is_some_and(|(slot, _)| slot == format!("b.{left_column}"))
            && bound_array_column(right, &sources, right_column)
                .is_some_and(|(slot, _)| slot == format!("a.{right_column}"))
    };
    let paired = paired(lhs, "oid", rhs, "typelem") || paired(rhs, "oid", lhs, "typelem");
    if !paired {
        return None;
    }
    // `where a.typcategory = 'A'`: the array categories, over the element side.
    let selection = select.selection.as_ref()?;
    let parts = conjuncts(selection);
    let [predicate] = parts.as_slice() else {
        return None;
    };
    let Expr::BinaryOp {
        left: lhs,
        op: sqlparser::ast::BinaryOperator::Eq,
        right: rhs,
    } = predicate
    else {
        return None;
    };
    // Bind against every visible input — an unqualified name both own is
    // ambiguous — and then require the element side, which is what the
    // producer's category column is.
    // A prepared statement's value is not in the text yet: the shape admits
    // the placeholder, and Execute's bound `'A'` is what selects the rows.
    let category_of = |expr: &Expr, literal: &Expr| {
        bound_array_column(expr, &sources, "typcategory")
            .filter(|_| {
                let literal = super::peel_nested(literal);
                literal_text(literal).as_deref() == Some("A")
                    || (shape_only && is_placeholder(literal))
            })
            .map(|(slot, _)| (slot, Cell::Text("A".to_string())))
    };
    let category = category_of(lhs, rhs).or_else(|| category_of(rhs, lhs))?;
    if category.0 != "a.typcategory" {
        return None;
    }
    // `select b.oid, b.typarray`: the array side's own columns.
    let mut projection = Vec::with_capacity(select.projection.len());
    for item in &select.projection {
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, None),
            SelectItem::ExprWithAlias { expr, alias } => (
                expr,
                // SQL syntax, not the wire field name.
                Some(resolved_ident(alias)),
            ),
            _ => return None,
        };
        // The array side's projection is the pair the producer supplies; any
        // other column, or the wrong side, would encode as an empty string.
        let name = column_of(expr)?;
        if !matches!(name.as_str(), "oid" | "typarray") {
            return None;
        }
        let (slot, kind) =
            bound_array_column(expr, &sources, &name).filter(|(slot, _)| slot.starts_with("b."))?;
        projection.push(Output {
            output: alias.clone().unwrap_or_else(|| name.clone()),
            slot,
            kind,
        });
    }
    // Both lists must contain the two array-side slots exactly once, but
    // neither list constrains the order of the other.
    let pair =
        |a: &str, b: &str| matches!((a, b), ("b.oid", "b.typarray") | ("b.typarray", "b.oid"));
    if projection.len() != 2 || !pair(&projection[0].slot, &projection[1].slot) {
        return None;
    }
    // `group by b.oid, b.typarray`: exactly the projected columns, which are
    // unique over the join key, so grouping changes no row.
    let sqlparser::ast::GroupByExpr::Expressions(grouped, modifiers) = &select.group_by else {
        return None;
    };
    let [first, second] = grouped.as_slice() else {
        return None;
    };
    let group_slot =
        |expr: &Expr| bound_array_column(expr, &sources, &column_of(expr)?).map(|(slot, _)| slot);
    if !modifiers.is_empty() || !pair(&group_slot(first)?, &group_slot(second)?) {
        return None;
    }
    let (ordering, placement) = {
        let exprs = match &query.order_by {
            Some(sqlparser::ast::OrderBy {
                kind: sqlparser::ast::OrderByKind::Expressions(exprs),
                interpolate: None,
            }) => exprs,
            _ => return None,
        };
        let mut ordering = Vec::with_capacity(exprs.len());
        let mut placement = Vec::with_capacity(exprs.len());
        for item in exprs {
            let slot = ordering_slot(
                &item.expr,
                &projection,
                CatalogQuery::PgTypeArrayTypes,
                &sources,
            )?;
            // A key is a grouped slot the producer emits; anything else has no
            // row value to sort on.
            if !projection.iter().any(|output| output.slot == slot) {
                return None;
            }
            ordering.push((slot, item.options.asc == Some(false)));
            placement.push(item.options.nulls_first);
        }
        (ordering, placement)
    };
    let (limit, offset) = row_window(query, shape_only)?;
    Some(CatalogPlan {
        kind: CatalogQuery::PgTypeArrayTypes,
        projection,
        equalities: vec![category],
        ordering,
        placement,
        limit,
        offset,
        regclass: None,
    })
}
