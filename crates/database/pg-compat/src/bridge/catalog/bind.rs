use sqlparser::ast::{Expr, SelectItem, UnaryOperator, Value};

use super::{
    resolved_ident,
    source::{relation_columns, Source},
    CatalogQuery, CellKind, Output,
};

/// The column an expression names: a bare or qualified identifier.
pub(super) fn column_of(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Identifier(ident) => Some(resolved_ident(ident)),
        Expr::CompoundIdentifier(parts) => Some(resolved_ident(parts.last()?)),
        _ => None,
    }
}

/// The slot an expression names, bound to one of `sources` and to `column`
/// when the caller names it. A qualified name must name the source it claims and
/// an unqualified one must be unambiguous.
pub(super) fn bound_column(
    expr: &Expr,
    sources: &[Source],
    column: &str,
) -> Option<(String, CellKind)> {
    bound_column_with(expr, sources, column, Source::kind)
}

/// [`bound_column`] against a source's full column set, for the array
/// bootstrap's plan.
pub(super) fn bound_array_column(
    expr: &Expr,
    sources: &[Source],
    column: &str,
) -> Option<(String, CellKind)> {
    bound_column_with(expr, sources, column, Source::array_kind)
}

type ColumnKind = fn(&Source, &str) -> Option<CellKind>;

fn bound_column_with(
    expr: &Expr,
    sources: &[Source],
    column: &str,
    kind: ColumnKind,
) -> Option<(String, CellKind)> {
    // A quoted name is literal, so it names only a column of that exact
    // spelling; an unquoted one folds.
    let (qualifier, name) = match super::peel_nested(expr) {
        Expr::Identifier(ident) => (None, resolved_ident(ident)),
        Expr::CompoundIdentifier(parts) => {
            let [qualifier, name] = parts.as_slice() else {
                return None;
            };
            (Some(resolved_ident(qualifier)), resolved_ident(name))
        }
        _ => return None,
    };
    if name != column {
        return None;
    }
    let matching: Vec<&Source> = match &qualifier {
        Some(qualifier) => sources
            .iter()
            .filter(|source| &source.key == qualifier)
            .collect(),
        None => sources
            .iter()
            .filter(|source| kind(source, &name).is_some())
            .collect(),
    };
    let [source] = matching.as_slice() else {
        // An unknown qualifier, or a name two sources both have: the statement
        // means something this plan cannot bind.
        return None;
    };
    Some((source.slot(&name), kind(source, &name)?))
}

/// The projected columns, bound to typed slots. `*` is the source's declared
/// columns, which its rows always carry.
/// Whether a slot is one the row producer emits, so it can be projected or
/// compared. A join operand that only appears in the `ON` clause is not.
pub(super) fn readable_slot(kind: CatalogQuery, slot: &str) -> bool {
    match kind {
        CatalogQuery::Relations => matches!(
            slot,
            "pg_namespace.nspname"
                | "pg_class.relkind"
                | "pg_class.relname"
                | "pg_class.relrowsecurity"
                | "pg_class.kind_label"
        ),
        CatalogQuery::Namespaces => slot == "pg_namespace.nspname",
        // The PK probe's producer emits its attributes' names and the
        // primary-key flag; the rest of the join's operands are conditions.
        CatalogQuery::PkColumns => matches!(slot, "pg_attribute.attname" | "pg_index.indisprimary"),
        CatalogQuery::PgTypeArrayTypes => {
            matches!(slot, "a.typelem" | "a.typcategory" | "b.oid" | "b.typarray")
        }
        _ => true,
    }
}

pub(super) fn projection_of(
    kind_of: CatalogQuery,
    select: &sqlparser::ast::Select,
    sources: &[Source],
) -> Option<Vec<Output>> {
    let resolve = |expr: &Expr| -> Option<(Option<String>, String)> {
        match expr {
            Expr::Identifier(ident) => Some((None, resolved_ident(ident))),
            Expr::CompoundIdentifier(parts) => {
                let [qualifier, name] = parts.as_slice() else {
                    return None;
                };
                Some((Some(resolved_ident(qualifier)), resolved_ident(name)))
            }
            _ => None,
        }
    };
    let mut projection = Vec::with_capacity(select.projection.len());
    for item in &select.projection {
        if let SelectItem::Wildcard(_) = item {
            let [source] = sources else {
                // `*` over a join names both sides' columns, which no statement
                // here asks for and this plan does not expand.
                return None;
            };
            for (name, kind) in relation_columns(source.relation)? {
                projection.push(Output {
                    output: (*name).to_string(),
                    slot: source.slot(name),
                    kind: *kind,
                });
            }
            continue;
        }
        let (expr, alias) = match item {
            SelectItem::UnnamedExpr(expr) => (expr, None),
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(resolved_ident(alias))),
            _ => return None,
        };
        let expr = super::peel_nested(expr);
        if kind_of == CatalogQuery::Relations && relation_label(expr, sources) {
            projection.push(Output {
                output: alias.unwrap_or_else(|| "case".into()),
                slot: "pg_class.kind_label".into(),
                kind: CellKind::Text,
            });
            continue;
        }
        let (qualifier, name) = resolve(expr)?;
        let matching: Vec<&Source> = match &qualifier {
            Some(qualifier) => sources
                .iter()
                .filter(|source| &source.key == qualifier)
                .collect(),
            None => sources
                .iter()
                .filter(|source| source.kind(&name).is_some())
                .collect(),
        };
        let [source] = matching.as_slice() else {
            return None;
        };
        let kind = source.kind(&name)?;
        let slot = source.slot(&name);
        if !readable_slot(kind_of, &slot) {
            return None;
        }
        projection.push(Output {
            output: alias.clone().unwrap_or_else(|| name.clone()),
            slot,
            kind,
        });
    }
    (!projection.is_empty()).then_some(projection)
}

/// Only the complete relation-kind mapping can read the producer's label.
fn relation_label(expr: &Expr, sources: &[Source]) -> bool {
    let Expr::Case {
        operand: None,
        conditions,
        else_result: None,
    } = expr
    else {
        return false;
    };
    conditions.len() == 3
        && conditions
            .iter()
            .zip([("r", "table"), ("v", "view"), ("m", "materialized_view")])
            .all(|(arm, (code, label))| {
                let Expr::BinaryOp {
                    left,
                    op: sqlparser::ast::BinaryOperator::Eq,
                    right,
                } = &arm.condition
                else {
                    return false;
                };
                bound_column(left, sources, "relkind").is_some()
                    && super::predicates::string_literal(right) == Some(code)
                    && super::predicates::string_literal(&arm.result) == Some(label)
            })
}

/// The slot a bare column names.
pub(super) fn bound_any(expr: &Expr, sources: &[Source]) -> Option<(String, CellKind)> {
    // A quoted name is literal, so it names only a column of that exact
    // spelling; an unquoted one folds.
    let (qualifier, name) = match super::peel_nested(expr) {
        Expr::Identifier(ident) => (None, resolved_ident(ident)),
        Expr::CompoundIdentifier(parts) => {
            let [qualifier, name] = parts.as_slice() else {
                return None;
            };
            (Some(resolved_ident(qualifier)), resolved_ident(name))
        }
        _ => return None,
    };
    let matching: Vec<&Source> = match &qualifier {
        Some(qualifier) => sources
            .iter()
            .filter(|source| &source.key == qualifier)
            .collect(),
        None => sources
            .iter()
            .filter(|source| source.kind(&name).is_some())
            .collect(),
    };
    let [source] = matching.as_slice() else {
        return None;
    };
    Some((source.slot(&name), source.kind(&name)?))
}

/// Parentheses do not affect name resolution. Only a bare name can refer
/// to an output, and an ambiguous output never falls back to an input.
pub(super) fn ordering_slot(
    expr: &Expr,
    projection: &[Output],
    kind: CatalogQuery,
    sources: &[Source],
) -> Option<String> {
    let expr = super::peel_nested(expr);
    if let Expr::Identifier(ident) = expr {
        let key = resolved_ident(ident);
        let mut named = projection.iter().filter(|output| output.output == key);
        if let Some(output) = named.next() {
            return named.next().is_none().then(|| output.slot.clone());
        }
    }
    let (slot, _) = match kind {
        CatalogQuery::PgTypeArrayTypes => bound_array_column(expr, sources, &column_of(expr)?)?,
        _ => bound_any(expr, sources)?,
    };
    Some(slot)
}

/// The `ORDER BY` keys bound to slots with their direction, and each one's
/// `NULLS FIRST`/`LAST` placement.
type Ordering = (Vec<(String, bool)>, Vec<Option<bool>>);

/// The `ORDER BY` keys, each bound to a slot with its direction.
pub(super) fn ordering_of(
    kind: CatalogQuery,
    query: &sqlparser::ast::Query,
    sources: &[Source],
    projection: &[Output],
) -> Option<Ordering> {
    let exprs = match &query.order_by {
        None => return Some((Vec::new(), Vec::new())),
        Some(sqlparser::ast::OrderBy {
            kind: sqlparser::ast::OrderByKind::Expressions(exprs),
            interpolate: None,
        }) => exprs,
        // `ORDER BY ALL` and `WITH FILL` are not keys this surface sorts.
        Some(_) => return None,
    };
    let mut ordering = Vec::with_capacity(exprs.len());
    let mut placement = Vec::with_capacity(exprs.len());
    for item in exprs {
        let slot = ordering_slot(&item.expr, projection, kind, sources)?;
        // A key the producer does not emit cannot be sorted on.
        if !readable_slot(kind, &slot) {
            return None;
        }
        ordering.push((slot, item.options.asc == Some(false)));
        placement.push(item.options.nulls_first);
    }
    Some((ordering, placement))
}

fn window_operand(expr: &Expr) -> Option<&Value> {
    let expr = match super::peel_nested(expr) {
        Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr,
        } => super::peel_nested(expr),
        expr => expr,
    };
    let Expr::Value(value) = expr else {
        return None;
    };
    Some(&value.value)
}

/// PostgreSQL row counts are nonnegative bigint values. A text binding
/// such as `+1` retains its sign until interpreted in this numeric context.
pub(in crate::bridge) fn window_value(expr: &Expr) -> Option<usize> {
    row_count(window_operand(expr)?)
}

fn row_count(value: &Value) -> Option<usize> {
    let (Value::Number(text, _) | Value::SingleQuotedString(text)) = value else {
        return None;
    };
    usize::try_from(text.parse::<i64>().ok()?).ok()
}

/// One `LIMIT` or `OFFSET` bound; `NULL` is no bound.
pub(crate) fn row_bound(expr: &Expr, shape_only: bool) -> Option<Option<usize>> {
    match window_operand(expr)? {
        Value::Null => Some(None),
        Value::Placeholder(_) if shape_only => Some(None),
        value => row_count(value).map(Some),
    }
}

/// The outermost `LIMIT`/`OFFSET`: an integer, `NULL`, or — for a prepared
/// statement's shape — a placeholder later bound to one. Any other bound is
/// refused, not dropped.
pub(super) fn row_window(
    query: &sqlparser::ast::Query,
    shape_only: bool,
) -> Option<(Option<usize>, Option<usize>)> {
    let limit = match query.limit.as_ref() {
        None => None,
        Some(expr) => row_bound(expr, shape_only)?,
    };
    let offset = match query.offset.as_ref() {
        None => None,
        Some(offset) => row_bound(&offset.value, shape_only)?,
    };
    Some((limit, offset))
}
