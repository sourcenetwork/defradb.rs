use sqlparser::ast::{
    AlterTableOperation, ColumnDef, ColumnOption, DataType, Expr, Ident, ObjectName,
    ReferentialAction, TableConstraint,
};

use crate::error::PgCompatError;
use crate::metadata::ParsedForeignKey;

use super::{graphql_name, object_name_to_string, table_name_only, SqlStatement};

fn cascade_action(
    action: &Option<ReferentialAction>,
    from_columns: usize,
    to_columns: usize,
) -> Result<bool, PgCompatError> {
    let cascade = matches!(action, Some(ReferentialAction::Cascade));
    // Metadata stores a single pair. Truncating a composite reference here
    // would delete unrelated families sharing the first column.
    if cascade && (from_columns != 1 || to_columns > 1) {
        return Err(PgCompatError::UnsupportedSql(
            "ON DELETE CASCADE requires a single-column foreign key".into(),
        ));
    }
    Ok(cascade)
}

/// A reference stores one pair of columns, but names every column it lists.
fn refuse_listed<'a>(columns: impl IntoIterator<Item = &'a Ident>) -> Result<(), PgCompatError> {
    columns
        .into_iter()
        .try_for_each(|column| graphql_name(&column.value).map(|_| ()))
}

/// A reference names its columns and the table it points to in the
/// statements that follow it.
fn refuse_foreign_key(foreign_key: &ParsedForeignKey) -> Result<(), PgCompatError> {
    graphql_name(&foreign_key.from_column)?;
    graphql_name(&foreign_key.to_table)?;
    graphql_name(&foreign_key.to_column).map(|_| ())
}

pub(super) fn translate_create_table(
    ct: &sqlparser::ast::CreateTable,
) -> Result<SqlStatement, PgCompatError> {
    // A row query selects the final identifier as a GraphQL root field.
    if let Some(name) = ct.name.0.last().and_then(|part| part.as_ident()) {
        if matches!(name.value.as_str(), "__schema" | "__type" | "__typename") {
            return Err(PgCompatError::UnsupportedSql(
                "table name is reserved for GraphQL introspection".into(),
            ));
        }
    }

    if ct.query.is_some() {
        return Err(PgCompatError::UnsupportedSql(
            "CREATE TABLE AS is not supported".into(),
        ));
    }

    let table_name = object_name_to_string(&ct.name);
    graphql_name(&table_name)?;

    let mut fields = Vec::new();
    let mut pk_columns = Vec::new();
    let mut inline_fks = Vec::new();

    for col in &ct.columns {
        graphql_name(&col.name.value)?;
        if let Some(sdl_field) = column_to_sdl_field(col) {
            fields.push(sdl_field);
        }

        for opt_def in &col.options {
            match &opt_def.option {
                ColumnOption::Unique {
                    is_primary: true, ..
                } => {
                    pk_columns.push(col.name.value.clone());
                }
                ColumnOption::ForeignKey {
                    foreign_table,
                    referred_columns,
                    on_delete,
                    ..
                } => {
                    refuse_listed(referred_columns)?;
                    let to_table = table_name_only(foreign_table);
                    let to_column = referred_columns
                        .first()
                        .map(|c| c.value.clone())
                        .unwrap_or_else(|| "id".to_string());
                    let cascade = cascade_action(on_delete, 1, referred_columns.len())?;
                    let constraint_name =
                        format!("{}_{}_{}_fk", table_name, col.name.value, to_table);
                    inline_fks.push(ParsedForeignKey {
                        constraint_name,
                        from_column: col.name.value.clone(),
                        to_table,
                        to_column,
                        on_delete_cascade: cascade,
                    });
                }
                _ => {}
            }
        }
    }

    for constraint in &ct.constraints {
        match constraint {
            TableConstraint::PrimaryKey { columns, .. } => {
                for col in columns {
                    let name = col.value.clone();
                    if !pk_columns.contains(&name) {
                        pk_columns.push(name);
                    }
                }
            }
            TableConstraint::ForeignKey {
                columns,
                foreign_table,
                referred_columns,
                on_delete,
                name,
                ..
            } => {
                refuse_listed(columns.iter().chain(referred_columns))?;
                if let Some(from_col) = columns.first() {
                    let to_table = table_name_only(foreign_table);
                    let to_column = referred_columns
                        .first()
                        .map(|c| c.value.clone())
                        .unwrap_or_else(|| "id".to_string());
                    let cascade = cascade_action(on_delete, columns.len(), referred_columns.len())?;
                    let constraint_name =
                        name.as_ref().map(|n| n.value.clone()).unwrap_or_else(|| {
                            format!("{}_{}_{}_fk", table_name, from_col.value, to_table)
                        });
                    inline_fks.push(ParsedForeignKey {
                        constraint_name,
                        from_column: from_col.value.clone(),
                        to_table,
                        to_column,
                        on_delete_cascade: cascade,
                    });
                }
            }
            _ => {}
        }
    }

    if fields.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "CREATE TABLE requires at least one column".into(),
        ));
    }
    for column in &pk_columns {
        graphql_name(column)?;
    }
    for foreign_key in &inline_fks {
        refuse_foreign_key(foreign_key)?;
    }

    let sdl = format!("type {} {{\n  {}\n}}", table_name, fields.join("\n  "));
    Ok(SqlStatement::CreateTable {
        sdl,
        table_name,
        primary_key_columns: pk_columns,
        inline_foreign_keys: inline_fks,
    })
}

pub(super) fn translate_create_index(
    ci: &sqlparser::ast::CreateIndex,
) -> Result<SqlStatement, PgCompatError> {
    let index_name = ci.name.as_ref().map(object_name_to_string);
    let table_name = object_name_to_string(&ci.table_name);
    let columns: Vec<String> = ci
        .columns
        .iter()
        .map(|c| match &c.expr {
            Expr::Identifier(ident) => ident.value.clone(),
            _ => format!("{}", c.expr),
        })
        .collect();
    Ok(SqlStatement::CreateIndex {
        index_name,
        table_name,
        columns,
    })
}

pub(super) fn translate_alter_table(
    name: &ObjectName,
    operations: &[AlterTableOperation],
) -> Result<SqlStatement, PgCompatError> {
    let table_name = table_name_only(name);
    let mut foreign_keys = Vec::new();

    for op in operations {
        if let AlterTableOperation::AddConstraint(TableConstraint::ForeignKey {
            columns,
            foreign_table,
            referred_columns,
            on_delete,
            name: constraint_name_opt,
            ..
        }) = op
        {
            refuse_listed(columns.iter().chain(referred_columns))?;
            if let Some(from_col) = columns.first() {
                let to_table = table_name_only(foreign_table);
                let to_column = referred_columns
                    .first()
                    .map(|c| c.value.clone())
                    .unwrap_or_else(|| "id".to_string());
                let cascade = cascade_action(on_delete, columns.len(), referred_columns.len())?;
                let cname = constraint_name_opt
                    .as_ref()
                    .map(|n| n.value.clone())
                    .unwrap_or_else(|| {
                        format!("{}_{}_{}_fk", table_name, from_col.value, to_table)
                    });
                foreign_keys.push(ParsedForeignKey {
                    constraint_name: cname,
                    from_column: from_col.value.clone(),
                    to_table,
                    to_column,
                    on_delete_cascade: cascade,
                });
            }
        }
    }

    if !foreign_keys.is_empty() {
        graphql_name(&table_name)?;
    }
    for foreign_key in &foreign_keys {
        refuse_foreign_key(foreign_key)?;
    }

    Ok(SqlStatement::AlterTable {
        table_name,
        foreign_keys,
    })
}

fn column_to_sdl_field(col: &ColumnDef) -> Option<String> {
    let name = &col.name.value;
    let defra_type = sql_type_to_defra(&col.data_type)?;
    Some(format!("{}: {}", name, defra_type))
}

fn sql_type_to_defra(dt: &DataType) -> Option<&'static str> {
    match dt {
        DataType::Text
        | DataType::Varchar(_)
        | DataType::CharVarying(_)
        | DataType::Character(_)
        | DataType::Char(_) => Some("String"),

        DataType::Integer(_) | DataType::Int(_) | DataType::SmallInt(_) | DataType::Int4(_) => {
            Some("Int")
        }

        DataType::BigInt(_) | DataType::Int8(_) => Some("Int"),

        DataType::Real | DataType::Float4 | DataType::Float(_) => Some("Float"),

        DataType::Double(_) | DataType::DoublePrecision | DataType::Float8 => Some("Float"),

        DataType::Boolean => Some("Boolean"),

        DataType::Timestamp(_, _) | DataType::Date => Some("DateTime"),

        DataType::JSON | DataType::JSONB => Some("JSON"),

        DataType::Bytea => Some("Blob"),

        _ => Some("String"),
    }
}
