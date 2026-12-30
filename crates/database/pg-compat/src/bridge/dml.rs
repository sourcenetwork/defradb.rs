use sqlparser::ast::{
    AssignmentTarget, BinaryOperator, Expr, FromTable, OnConflictAction, OnInsert, OrderByKind,
    Query, SelectItem, SetExpr, Statement, TableObject, Value,
};

use crate::error::PgCompatError;

use super::aggregate;
use super::expr::{
    bind_where, expr_to_field_name, graphql_string, translate_limit_expr, translate_order,
    translate_projection, translate_synthetic_query, translate_where, typed_graphql_value,
};
use super::join;
use super::params::statement_table;
use super::set_ops;
use super::{
    extract_table_name, object_name_to_string, DeleteSelector, FieldTypeMap, MutationKind,
    SqlStatement, UpsertRow,
};

pub(crate) enum DescribeTarget {
    NoData,
    Synthetic,
    Table(String),
    Join(join::JoinPlan),
}

/// Check the parsed FROM shape before the SELECT/RETURNING fallback: a query
/// can start with WITH, and a comma join has no JOIN keyword.
pub(crate) fn describe_target(sql: &str) -> crate::Result<DescribeTarget> {
    let Some(mut statement) = super::parse_statement(sql)? else {
        return Ok(DescribeTarget::NoData);
    };
    if let Statement::Query(query) = &mut statement {
        if let Some(plan) = join::describe_query(query)? {
            return Ok(DescribeTarget::Join(plan));
        }
        fetch_limit(query, true)?;
        describe_operand_fetch(&query.body, false)?;
    }
    match &statement {
        Statement::Query(_)
        | Statement::Update {
            returning: Some(_), ..
        } => {}
        Statement::Insert(insert) if insert.returning.is_some() => {}
        Statement::Delete(delete) if delete.returning.is_some() => {}
        _ => return Ok(DescribeTarget::NoData),
    }
    Ok(match statement_table(&statement) {
        Some(table) => DescribeTarget::Table(table),
        None => DescribeTarget::Synthetic,
    })
}

/// Check parenthesized bounds in execution order, without binding parameters.
/// A set arm must itself translate to a SELECT, not a second set operation.
fn describe_operand_fetch(mut body: &SetExpr, in_set: bool) -> crate::Result<()> {
    while let SetExpr::Query(inner) = body {
        fetch_limit(inner, true)?;
        body = &inner.body;
    }
    if let SetExpr::SetOperation { left, right, .. } = body {
        if in_set {
            return Err(PgCompatError::UnsupportedSetOperand);
        }
        describe_operand_fetch(left, true)?;
        describe_operand_fetch(right, true)?;
    }
    Ok(())
}

/// FETCH limits the final rows. Only an ordinary SELECT can push that
/// bound into the collection query. Joins validate their own windows.
fn fetch_limit(query: &Query, shape_only: bool) -> crate::Result<Option<usize>> {
    let Some(fetch) = &query.fetch else {
        return Ok(None);
    };
    if join::involves_join(&query.body) {
        return Ok(None);
    }
    if !matches!(query.body.as_ref(), SetExpr::Select(select)
        if select.from.len() == 1 && select.distinct.is_none()
            && !aggregate::is_aggregate_query(select) && !aggregate::has_group_by(select))
    {
        return Err(PgCompatError::UnsupportedSql(
            "FETCH requires an ordinary SELECT".into(),
        ));
    }
    if query.limit.is_some() {
        return Err(PgCompatError::UnsupportedSql("LIMIT with FETCH".into()));
    }
    if fetch.with_ties {
        return Err(PgCompatError::UnsupportedSql("FETCH WITH TIES".into()));
    }
    if fetch.percent {
        return Err(PgCompatError::UnsupportedSql("FETCH PERCENT".into()));
    }
    match &fetch.quantity {
        None => Ok(Some(1)),
        Some(Expr::Value(value))
            if matches!(value.value, Value::Null)
                || (shape_only && matches!(value.value, Value::Placeholder(_))) =>
        {
            Ok(None)
        }
        Some(expr) => super::catalog::bind::window_value(expr)
            .map(Some)
            .ok_or_else(|| {
                PgCompatError::UnsupportedSql(format!("invalid FETCH quantity: {expr}"))
            }),
    }
}

pub(crate) fn translate_query(
    query: &sqlparser::ast::Query,
    field_types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let fetch = fetch_limit(query, false)?;
    let select = match query.body.as_ref() {
        SetExpr::Query(inner) => {
            if join::involves_join(&inner.body) {
                join::validate_outer_query(query)?;
            }
            let mut statement = translate_query(inner, field_types)?;
            if let SqlStatement::Join(plan) = &mut statement {
                plan.apply_outer_page(query)?;
            }
            return Ok(statement);
        }
        SetExpr::Select(s) => s,
        SetExpr::SetOperation { .. } => {
            return set_ops::translate_set_operation(query.body.as_ref(), query);
        }
        _ => {
            return Err(PgCompatError::UnsupportedSql(
                "only simple SELECT statements are supported".into(),
            ))
        }
    };

    if select.from.is_empty() {
        return translate_synthetic_query(&select.projection);
    }

    // Check for JOINs (must come before aggregate check — a query can have both)
    if join::has_joins(select) {
        return join::translate_join(select, query).map(SqlStatement::Join);
    }

    if select.from.len() != 1 {
        return Err(PgCompatError::UnsupportedSql(
            "exactly one FROM table is required".into(),
        ));
    }

    // Validate grouped HAVING even when no recognized aggregate is projected.
    if select.having.is_some() && aggregate::has_group_by(select) {
        return aggregate::translate_group_by(select, query, field_types);
    }

    // Check for aggregates in projection
    if aggregate::is_aggregate_query(select) {
        if aggregate::has_group_by(select) {
            return aggregate::translate_group_by(select, query, field_types);
        }
        return aggregate::translate_aggregate(select, query, field_types);
    }

    // Check for DISTINCT
    let is_distinct = select.distinct.is_some();

    let table_name = extract_table_name(&select.from[0].relation)?;

    let fields = translate_projection(&select.projection)?;

    let mut args = Vec::new();

    // GraphQL limit zero is unbounded, and cached views ignore docID.
    // A contradictory filter preserves projection and predicate validation
    // on both collection and view plans without returning any rows.
    let empty = "_docID: {_in: []}";
    if let Some(ref selection) = select.selection {
        let filter = translate_where(selection, field_types)?;
        if fetch == Some(0) {
            args.push(format!("filter: {{_and: [{{{filter}}}, {{{empty}}}]}}"));
        } else {
            args.push(format!("filter: {{{filter}}}"));
        }
    } else if fetch == Some(0) {
        args.push(format!("filter: {{{empty}}}"));
    }

    if let Some(ref order_by) = query.order_by {
        match order_by {
            sqlparser::ast::OrderBy {
                kind: OrderByKind::All { .. },
                ..
            } => {}
            sqlparser::ast::OrderBy {
                kind: OrderByKind::Expressions(exprs),
                ..
            } => {
                if !exprs.is_empty() {
                    let order = translate_order(exprs)?;
                    args.push(format!("order: {}", order));
                }
            }
        }
    }

    match fetch {
        Some(0) => {}
        Some(count) => args.push(format!("limit: {count}")),
        None => {
            if let Some(limit) = &query.limit {
                args.push(format!("limit: {}", translate_limit_expr(limit)?));
            }
        }
    }

    if let Some(ref offset) = query.offset {
        let off = translate_limit_expr(&offset.value)?;
        args.push(format!("offset: {}", off));
    }

    let args_str = if args.is_empty() {
        String::new()
    } else {
        format!("({})", args.join(", "))
    };

    let stmt = SqlStatement::Query(format!(
        "query {{ {}{} {{ {} }} }}",
        table_name, args_str, fields
    ));

    if is_distinct {
        return Ok(SqlStatement::Distinct {
            inner: Box::new(stmt),
        });
    }

    Ok(stmt)
}

pub(super) fn translate_insert(
    insert: &sqlparser::ast::Insert,
    field_types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = match &insert.table {
        TableObject::TableName(name) => object_name_to_string(name),
        _ => {
            return Err(PgCompatError::UnsupportedSql(
                "only simple table names are supported for INSERT".into(),
            ))
        }
    };

    if insert.columns.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "INSERT requires explicit column list".into(),
        ));
    }

    let col_names: Vec<&str> = insert.columns.iter().map(|c| c.value.as_str()).collect();
    let rows = extract_insert_values(insert)?;
    for row in rows {
        if row.len() != col_names.len() {
            return Err(PgCompatError::UnsupportedSql(format!(
                "VALUES row has {} values but {} columns specified",
                row.len(),
                col_names.len()
            )));
        }
    }

    if let Some(OnInsert::OnConflict(conflict)) = &insert.on {
        // A targetless DO NOTHING follows the ordinary insert path. A
        // collection-wide existence check would suppress unrelated rows.
        if conflict.conflict_target.is_some()
            || !matches!(conflict.action, OnConflictAction::DoNothing)
        {
            return translate_upsert(insert, &table_name, conflict, field_types, &col_names, rows);
        }
    }

    let input_objects = rows
        .iter()
        .map(|row| {
            let values = input_values(&col_names, row, field_types)?;
            Ok(input_object(&col_names, &values))
        })
        .collect::<Result<Vec<_>, PgCompatError>>()?;
    let input_str = if input_objects.len() == 1 {
        input_objects.into_iter().next().unwrap()
    } else {
        format!("[{}]", input_objects.join(", "))
    };

    let return_fields = translate_returning(&insert.returning);
    let mutation_name = format!("add_{}", table_name);

    let graphql = format!(
        "mutation {{ {}(input: {}) {{ {} }} }}",
        mutation_name, input_str, return_fields
    );

    Ok(SqlStatement::Mutation {
        graphql,
        table_name,
        mutation_name,
        kind: MutationKind::Insert,
        returning: insert.returning.as_ref().map(|_| return_fields),
    })
}

/// Render each value once so the insert and conflict filter use identical literals.
fn input_values(
    col_names: &[&str],
    row: &[Expr],
    field_types: Option<&FieldTypeMap>,
) -> Result<Vec<String>, PgCompatError> {
    col_names
        .iter()
        .zip(row)
        .map(|(col, val)| typed_graphql_value(val, field_types.and_then(|ft| ft.get(*col))))
        .collect()
}

fn input_object(col_names: &[&str], values: &[String]) -> String {
    let mut input = String::from("{");
    for (index, (col, value)) in col_names.iter().zip(values).enumerate() {
        if index != 0 {
            input.push_str(", ");
        }
        input.push_str(col);
        input.push_str(": ");
        input.push_str(value);
    }
    input.push('}');
    input
}

fn translate_upsert(
    insert: &sqlparser::ast::Insert,
    table_name: &str,
    conflict: &sqlparser::ast::OnConflict,
    field_types: Option<&FieldTypeMap>,
    col_names: &[&str],
    values_rows: &[Vec<Expr>],
) -> Result<SqlStatement, PgCompatError> {
    if values_rows.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "INSERT ON CONFLICT requires at least one VALUES row".into(),
        ));
    }

    let update_fields = match &conflict.action {
        OnConflictAction::DoUpdate(do_update) => {
            if do_update.selection.is_some() {
                return Err(PgCompatError::UnsupportedSql(
                    "ON CONFLICT DO UPDATE WHERE is not supported".into(),
                ));
            }
            let mut fields = Vec::new();
            for assign in &do_update.assignments {
                let col = assignment_target_name(&assign.target)?;
                let type_hint = field_types.and_then(|ft| ft.get(col.as_str()));
                let val = typed_graphql_value(&assign.value, type_hint)?;
                fields.push(format!("{}: {}", col, val));
            }
            Some(format!("{{{}}}", fields.join(", ")))
        }
        OnConflictAction::DoNothing => None,
    };

    let conflict_cols = match &conflict.conflict_target {
        Some(sqlparser::ast::ConflictTarget::Columns(cols)) if !cols.is_empty() => cols,
        _ => {
            let action = match &conflict.action {
                OnConflictAction::DoNothing => "DO NOTHING",
                OnConflictAction::DoUpdate(_) => "DO UPDATE",
            };
            return Err(PgCompatError::UnsupportedSql(format!(
                "ON CONFLICT {action} requires a column conflict target"
            )));
        }
    };

    let mut target = Vec::with_capacity(conflict_cols.len());
    for col in conflict_cols {
        let name = col.value.as_str();
        let Some(index) = col_names.iter().position(|c| *c == name) else {
            return Err(PgCompatError::UnsupportedSql(format!(
                "ON CONFLICT column `{name}` is not in the INSERT column list"
            )));
        };
        target.push((name, index));
    }

    let return_fields = translate_returning(&insert.returning);
    let insert_mutation_name = format!("add_{}", table_name);
    let update_mutation_name = format!("update_{}", table_name);
    let mut rows = Vec::with_capacity(values_rows.len());
    for row in values_rows {
        let values = input_values(col_names, row, field_types)?;
        let input = input_object(col_names, &values);
        let insert_graphql =
            format!("mutation {{ {insert_mutation_name}(input: {input}) {{ {return_fields} }} }}");
        // Only SQL NULL renders as bare null. Text 'null' is quoted.
        if target.iter().any(|&(_, index)| values[index] == "null") {
            rows.push(UpsertRow {
                insert_graphql,
                check_graphql: None,
                update_graphql: None,
            });
            continue;
        }
        let mut parts = Vec::with_capacity(target.len());
        for &(name, index) in &target {
            let value = &values[index];
            parts.push(format!("{name}: {{_eq: {value}}}"));
        }
        let filter = parts.join(", ");
        rows.push(UpsertRow {
            insert_graphql,
            check_graphql: Some(format!("query {{ {table_name}(filter: {{{filter}}}) {{ _docID }} }}")),
            update_graphql: update_fields.as_ref().map(|fields| format!(
                "mutation {{ {update_mutation_name}(filter: {{{filter}}}, input: {fields}) {{ {return_fields} }} }}"
            )),
        });
    }

    Ok(SqlStatement::Upsert {
        table_name: table_name.to_string(),
        rows,
        returning: insert.returning.as_ref().map(|_| return_fields),
    })
}

fn extract_insert_values(insert: &sqlparser::ast::Insert) -> Result<&[Vec<Expr>], PgCompatError> {
    let source = insert
        .source
        .as_ref()
        .ok_or_else(|| PgCompatError::UnsupportedSql("INSERT requires VALUES clause".into()))?;

    match source.body.as_ref() {
        SetExpr::Values(values) => Ok(&values.rows),
        _ => Err(PgCompatError::UnsupportedSql(
            "only INSERT ... VALUES is supported".into(),
        )),
    }
}

pub(super) fn translate_update(
    table: &sqlparser::ast::TableWithJoins,
    assignments: &[sqlparser::ast::Assignment],
    selection: Option<&Expr>,
    returning: Option<&[SelectItem]>,
    field_types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = extract_table_name(&table.relation)?;

    if assignments.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "UPDATE requires at least one SET assignment".into(),
        ));
    }

    let mut input_fields = Vec::with_capacity(assignments.len());
    for assign in assignments {
        let col = assignment_target_name(&assign.target)?;
        validate_assignment_value(&col, &assign.value)?;
        let type_hint = field_types.and_then(|ft| ft.get(col.as_str()));
        let val = typed_graphql_value(&assign.value, type_hint)?;
        input_fields.push(format!("{}: {}", col, val));
    }
    let input_str = format!("{{{}}}", input_fields.join(", "));

    let mut args = Vec::new();

    if let Some(sel) = selection {
        args.push(mutation_selector(sel, field_types)?);
    }

    args.push(format!("input: {}", input_str));

    let return_fields = translate_returning(&returning.map(|s| s.to_vec()));
    let mutation_name = format!("update_{}", table_name);

    let graphql = format!(
        "mutation {{ {}({}) {{ {} }} }}",
        mutation_name,
        args.join(", "),
        return_fields
    );

    Ok(SqlStatement::Mutation {
        graphql,
        table_name,
        mutation_name,
        kind: MutationKind::Update,
        returning: returning.map(|_| return_fields),
    })
}

pub(super) fn translate_delete(
    delete: &sqlparser::ast::Delete,
    field_types: Option<&FieldTypeMap>,
) -> Result<SqlStatement, PgCompatError> {
    let tables = match &delete.from {
        FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
    };

    if tables.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "DELETE requires a FROM table".into(),
        ));
    }

    let table_name = extract_table_name(&tables[0].relation)?;
    let selector = match &delete.selection {
        None => DeleteSelector::All,
        Some(expr) => match try_extract_docid(expr) {
            Some(id) => DeleteSelector::DocId(id.to_owned()),
            None => DeleteSelector::Filter(bind_where(expr, field_types)?),
        },
    };
    let return_fields = translate_returning(&delete.returning);
    let mutation_name = format!("delete_{table_name}");
    let graphql = selector.operation("mutation", &table_name, &mutation_name, &return_fields);

    Ok(SqlStatement::Mutation {
        graphql,
        table_name,
        mutation_name,
        kind: MutationKind::Delete {
            selector,
            returning: delete.returning.is_some(),
        },
        returning: delete.returning.as_ref().map(|_| return_fields),
    })
}

fn mutation_selector(
    expr: &Expr,
    field_types: Option<&FieldTypeMap>,
) -> Result<String, PgCompatError> {
    if let Some(doc_id) = try_extract_docid(expr) {
        return Ok(format!("docID: {}", graphql_string(doc_id)));
    }
    let filter = translate_where(expr, field_types)?;
    Ok(format!("filter: {{{filter}}}"))
}

fn try_extract_docid(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::BinaryOp { left, op, right } if *op == BinaryOperator::Eq => {
            if expr_to_field_name(left).ok()? != "_docID" {
                return None;
            }
            let Expr::Value(value) = right.as_ref() else {
                return None;
            };
            match &value.value {
                Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Some(s),
                _ => None,
            }
        }
        Expr::Nested(inner) => try_extract_docid(inner),
        _ => None,
    }
}

fn assignment_target_name(target: &AssignmentTarget) -> Result<String, PgCompatError> {
    match target {
        AssignmentTarget::ColumnName(name) => Ok(object_name_to_string(name)),
        _ => Err(PgCompatError::UnsupportedSql(
            "only simple column assignments are supported".into(),
        )),
    }
}

/// Reject arithmetic expressions like `counter = counter + 1`.
fn validate_assignment_value(col: &str, value: &Expr) -> Result<(), PgCompatError> {
    match value {
        Expr::BinaryOp { .. } => Err(PgCompatError::UnsupportedSql(format!(
            "arithmetic expressions in SET clause for '{}' are not supported; \
             use GraphQL _increment/_decrement mutations instead",
            col
        ))),
        _ => Ok(()),
    }
}

fn translate_returning(returning: &Option<Vec<SelectItem>>) -> String {
    match returning {
        Some(items) if !items.is_empty() => {
            let fields: Vec<String> = items
                .iter()
                .map(|item| match item {
                    SelectItem::UnnamedExpr(Expr::Identifier(ident)) => ident.value.clone(),
                    SelectItem::Wildcard(_) => "*".to_string(),
                    other => format!("{}", other),
                })
                .collect();
            fields.join(" ")
        }
        _ => "_docID".to_string(),
    }
}
