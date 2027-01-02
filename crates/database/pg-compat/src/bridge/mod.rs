pub(crate) mod aggregate;
mod catalog;
mod ddl;
pub(crate) mod dml;
pub(crate) mod expr;
pub(crate) mod join;
mod params;
mod parser;
pub(crate) mod set_ops;
#[cfg(test)]
mod tests;

use rapidhash::RapidHashMap;
use schema::ScalarKind;
use sqlparser::ast::{ObjectName, Statement, TableFactor};

use crate::error::PgCompatError;
use crate::metadata::ParsedForeignKey;

#[cfg(test)]
pub use catalog::catalog_query;
pub use catalog::{
    catalog_classification, catalog_shape, is_system_catalog_query, CatalogPlan, CatalogQuery,
    CatalogStatement, Cell,
};
pub use params::{count_params, is_abort_transaction, is_transaction_control, substitute_params};
pub(crate) use params::{extract_table_from_set_expr, statement_table};

/// Map of field name → scalar kind, used for schema-aware type coercion.
pub type FieldTypeMap = RapidHashMap<String, ScalarKind>;

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum MutationKind {
    Insert,
    Update,
    Delete {
        selector: DeleteSelector,
        returning: bool,
    },
}

/// Discovery and deletion bind exactly the same selection.
#[derive(Clone, Debug, PartialEq)]
pub enum DeleteSelector {
    All,
    DocId(String),
    Filter(serde_json::Value),
}

impl DeleteSelector {
    pub(crate) fn operation(
        &self,
        operation: &str,
        table: &str,
        name: &str,
        fields: &str,
    ) -> String {
        match self {
            Self::All => format!("{operation} {{ {name} {{ {fields} }} }}"),
            Self::DocId(_) => {
                format!("{operation}($ids: [ID!]) {{ {name}(docID: $ids) {{ {fields} }} }}")
            }
            Self::Filter(_) => format!(
                "{operation}($filter: {table}FilterArg) {{ {name}(filter: $filter) {{ {fields} }} }}"
            ),
        }
    }

    pub(crate) fn variables(&self) -> Option<serde_json::Value> {
        match self {
            Self::All => None,
            Self::DocId(id) => Some(serde_json::json!({"ids": [id]})),
            Self::Filter(filter) => Some(serde_json::json!({"filter": filter})),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstantArgument {
    /// A non-NULL constant literal argument, counting like `COUNT(*)`.
    NonNull,
    /// A NULL argument, whose result is always zero.
    Null,
    /// A `DISTINCT` non-NULL constant, which is one for any non-empty input.
    Distinct,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AggregateExpr {
    pub func: AggFunc,
    pub field: Option<String>,
    pub alias: String,
    pub distinct: bool,
    pub constant: Option<ConstantArgument>,
}

/// A grouped predicate bound to a projected aggregate at SQL translation.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum HavingPredicate {
    Compare(AggFunc, HavingOp, f64),
    And(Box<(Self, Self)>),
    Or(Box<(Self, Self)>),
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum HavingOp {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum JoinType {
    Inner,
    Left,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SetOp {
    Union,
    UnionAll,
    Intersect,
    Except,
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum SqlStatement {
    Query(String),
    Mutation {
        graphql: String,
        table_name: String,
        mutation_name: String,
        kind: MutationKind,
        returning: Option<String>,
    },
    Begin,
    Commit,
    Rollback,
    CreateTable {
        sdl: String,
        table_name: String,
        primary_key_columns: Vec<String>,
        inline_foreign_keys: Vec<ParsedForeignKey>,
    },
    DropTable,
    CreateIndex {
        index_name: Option<String>,
        table_name: String,
        columns: Vec<String>,
    },
    AlterTable {
        table_name: String,
        foreign_keys: Vec<ParsedForeignKey>,
    },
    /// SELECT without FROM — synthetic result from expression evaluation.
    SyntheticQuery {
        columns: Vec<(String, String)>,
    },
    /// INSERT ... ON CONFLICT — one ordered set of rows.
    Upsert {
        table_name: String,
        rows: Vec<UpsertRow>,
        returning: Option<String>,
    },
    /// Aggregate query (COUNT, SUM, AVG, MIN, MAX) without GROUP BY.
    Aggregate {
        table_name: String,
        aggregates: Vec<AggregateExpr>,
        filter: Option<String>,
    },
    /// GROUP BY query with aggregates.
    GroupBy {
        table_name: String,
        group_columns: Vec<String>,
        aggregates: Vec<AggregateExpr>,
        non_agg_columns: Vec<String>,
        filter: Option<String>,
        having_filter: Option<HavingPredicate>,
    },
    /// JOIN query — multiple tables joined in memory.
    Join(join::JoinPlan),
    /// SELECT DISTINCT — wraps another statement and deduplicates.
    Distinct {
        inner: Box<SqlStatement>,
    },
    /// Set operations: UNION, INTERSECT, EXCEPT.
    SetOperation {
        left_query: Box<sqlparser::ast::Query>,
        right_query: Box<sqlparser::ast::Query>,
        op: SetOp,
    },
    /// Subquery: IN (subquery) or EXISTS (subquery).
    #[allow(dead_code)]
    Subquery {
        outer_table: String,
        outer_filter: Option<String>,
        outer_fields: String,
        inner_table: String,
        inner_column: String,
        join_column: String,
        negated: bool,
    },
}

/// One row of an `INSERT ... ON CONFLICT`: the statements the handler runs for
/// it, in order, as the single-row path builds them today.
#[derive(Debug, PartialEq)]
pub struct UpsertRow {
    /// A NULL component makes the key distinct without a lookup.
    pub check_graphql: Option<String>,
    pub insert_graphql: String,
    /// `None` for `DO NOTHING`.
    pub update_graphql: Option<String>,
}

// Parse the original token before narrowing to the platform's index size.
// JOIN casts have their own error contract, even for an inner cast.
fn page_number(
    text: &str,
    expr: &sqlparser::ast::Expr,
    cast_max: Option<i64>,
) -> crate::Result<usize> {
    let unsupported =
        || PgCompatError::UnsupportedSql(format!("unsupported LIMIT/OFFSET expression: {expr}"));
    let invalid_cast = || PgCompatError::UnsupportedSql(format!("invalid LIMIT/OFFSET: {expr}"));
    match text.parse::<i64>() {
        Ok(value) if cast_max.is_some_and(|max| value > max) => Err(invalid_cast()),
        Ok(value) => usize::try_from(value).map_err(|_| unsupported()),
        Err(e) if *e.kind() == std::num::IntErrorKind::PosOverflow => {
            if cast_max.is_some() {
                Err(invalid_cast())
            } else if text
                .strip_prefix('+')
                .unwrap_or(text)
                .bytes()
                .all(|b| b.is_ascii_digit())
            {
                Err(PgCompatError::PageOutOfRange)
            } else {
                Err(unsupported())
            }
        }
        Err(_) => Err(unsupported()),
    }
}

/// Parse a SQL string and translate it to a structured statement (no type coercion).
#[cfg(test)]
pub fn sql_to_graphql(sql: &str) -> crate::Result<SqlStatement> {
    sql_to_graphql_typed(sql, None)
}

/// Parse a SQL string with schema-aware type coercion for mutations.
///
/// When `field_types` is provided, numeric values targeting String fields
/// are quoted as GraphQL strings instead of bare numbers.
#[cfg(test)]
pub fn sql_to_graphql_typed(
    sql: &str,
    field_types: Option<&FieldTypeMap>,
) -> crate::Result<SqlStatement> {
    let statement =
        parse_statement(sql)?.ok_or_else(|| PgCompatError::SqlParse("empty query".into()))?;
    translate_statement(&statement, field_types)
}

pub(crate) fn parse_statement(sql: &str) -> crate::Result<Option<Statement>> {
    if is_abort_transaction(sql) {
        return Ok(Some(Statement::Rollback {
            chain: false,
            savepoint: None,
        }));
    }
    let statements = parser::parse_tokens(parser::tokenize(sql)?)?;
    Ok(statements.into_iter().next())
}

pub(crate) fn translate_statement(
    statement: &Statement,
    field_types: Option<&FieldTypeMap>,
) -> crate::Result<SqlStatement> {
    match statement {
        Statement::Query(query) => dml::translate_query(query, field_types),
        Statement::Insert(insert) => dml::translate_insert(insert, field_types),
        Statement::Update {
            table,
            assignments,
            selection,
            returning,
            ..
        } => dml::translate_update(
            table,
            assignments,
            selection.as_ref(),
            returning.as_deref(),
            field_types,
        ),
        Statement::Delete(delete) => dml::translate_delete(delete, field_types),
        Statement::StartTransaction { .. } => Ok(SqlStatement::Begin),
        Statement::Commit { .. } => Ok(SqlStatement::Commit),
        Statement::Rollback { .. } => Ok(SqlStatement::Rollback),
        Statement::CreateTable(ct) => ddl::translate_create_table(ct),
        Statement::Drop { .. } => Ok(SqlStatement::DropTable),
        Statement::CreateIndex(ci) => ddl::translate_create_index(ci),
        Statement::AlterTable {
            name, operations, ..
        } => ddl::translate_alter_table(name, operations),
        other => Err(PgCompatError::UnsupportedSql(format!(
            "unsupported statement: {}",
            statement_kind(other)
        ))),
    }
}

fn statement_kind(stmt: &Statement) -> &'static str {
    match stmt {
        Statement::CreateTable { .. } => "CREATE TABLE",
        Statement::Drop { .. } => "DROP",
        Statement::AlterTable { .. } => "ALTER TABLE",
        Statement::CreateIndex { .. } => "CREATE INDEX",
        _ => "unsupported statement",
    }
}

// ── Shared helpers used across bridge submodules ──

/// Whether `error` refuses a name that is not a GraphQL name, which a
/// statement is refused with as it stands, whatever it was found in.
pub(super) fn is_name_refusal(error: &PgCompatError) -> bool {
    matches!(error, PgCompatError::UnsupportedSql(message) if message.starts_with("Names must match"))
}

/// An identifier a statement writes into the GraphQL it becomes: any other
/// would be read as more GraphQL.
pub(crate) fn graphql_name(name: &str) -> Result<&str, PgCompatError> {
    match schema::is_name(name) {
        true => Ok(name),
        false => Err(PgCompatError::UnsupportedSql(schema::name_refusal(name))),
    }
}

pub(crate) fn extract_table_name(table: &TableFactor) -> Result<String, PgCompatError> {
    match table {
        TableFactor::Table { name, .. } => {
            graphql_name(&object_name_to_string(name)).map(str::to_owned)
        }
        _ => Err(PgCompatError::UnsupportedSql(
            "only simple table references are supported".into(),
        )),
    }
}

pub(crate) fn object_name_to_string(name: &ObjectName) -> String {
    name.0
        .iter()
        .filter_map(|p| p.as_ident().map(|i| i.value.clone()))
        .collect::<Vec<_>>()
        .join(".")
}

pub(crate) fn table_name_only(name: &ObjectName) -> String {
    name.0
        .iter()
        .rev()
        .find_map(|p| p.as_ident().map(|i| i.value.clone()))
        .unwrap_or_default()
}
