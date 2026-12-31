use sqlparser::ast::{
    AlterTableOperation, ColumnDef, ColumnOption, ColumnOptionDef, ConstraintCharacteristics,
    DataType, DeferrableInitial, Expr, Ident, ObjectName, ObjectType, ReferentialAction,
    TableConstraint, UnaryOperator, Value,
};

use rapidhash::RapidHashSet;

use crate::error::PgCompatError;
use crate::metadata::ParsedForeignKey;

use super::{graphql_name, table_name_only, SqlStatement};

/// One column of an index, in the order the index lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexColumn {
    pub name: String,
    pub descending: bool,
}

/// The name of an index a statement asks for. A name the statement gives is
/// the index's; a name it does not is the one PostgreSQL would give it, with
/// the first number after it that no relation holds, which only the
/// relations the statement meets can say.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexName {
    Given(String),
    Derived(String),
}

impl IndexName {
    pub fn text(&self) -> &str {
        match self {
            Self::Given(name) | Self::Derived(name) => name,
        }
    }
}

/// An index a statement asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexSpec {
    pub name: IndexName,
    pub columns: Vec<IndexColumn>,
    pub unique: bool,
}

impl IndexSpec {
    fn over(name: IndexName, columns: &[String], unique: bool) -> Self {
        Self {
            name,
            columns: columns
                .iter()
                .map(|name| IndexColumn {
                    name: name.clone(),
                    descending: false,
                })
                .collect(),
            unique,
        }
    }

    pub fn column_names(&self) -> Vec<&str> {
        self.columns
            .iter()
            .map(|column| column.name.as_str())
            .collect()
    }
}

/// Settle the name of each index, in the order the statement lists them: a
/// given name must be free, and a derived one takes the first number after it
/// that is. `taken` holds the names of the relations that exist and of the
/// table the statement makes, and gains each name settled. Returns the
/// name that was already taken.
pub fn resolve_index_names(
    indexes: &mut [IndexSpec],
    taken: &mut RapidHashSet<String>,
) -> Result<(), String> {
    for index in indexes {
        let name = match &index.name {
            IndexName::Given(name) => {
                if taken.contains(name) {
                    return Err(name.clone());
                }
                name.clone()
            }
            IndexName::Derived(base) => free_name(base, taken),
        };
        taken.insert(name.clone());
        index.name = IndexName::Given(name);
    }
    Ok(())
}

/// One change an `ALTER TABLE` makes to the table's definition.
#[derive(Debug, Clone, PartialEq)]
pub enum AlterStep {
    AddColumn {
        name: String,
        /// The definition patch that adds the field.
        patch: String,
        if_not_exists: bool,
        /// The unique index `UNIQUE` on the column asks for.
        unique: Option<IndexSpec>,
    },
    AddUnique(IndexSpec),
}

impl AlterStep {
    /// Whether the step defines a unique index.
    pub fn makes_unique_index(&self) -> bool {
        matches!(
            self,
            Self::AddUnique(_)
                | Self::AddColumn {
                    unique: Some(_),
                    ..
                }
        )
    }
}

fn not_supported(what: impl std::fmt::Display) -> PgCompatError {
    PgCompatError::NotSupported(format!(
        "{what} is not supported over the Postgres wire protocol"
    ))
}

/// The name PostgreSQL gives a constraint's index: the table and the columns
/// it names, then `suffix`.
fn derived_name(table: &str, columns: &[String], suffix: &str) -> String {
    format!("{table}_{}_{suffix}", columns.join("_"))
}

/// `name`, or `name` with the first number after it that no name in `taken`
/// has, as PostgreSQL numbers a repeated key.
fn free_name(name: &str, taken: &RapidHashSet<String>) -> String {
    if !taken.contains(name) {
        return name.to_owned();
    }
    (1..)
        .map(|number| format!("{name}{number}"))
        .find(|candidate| !taken.contains(candidate))
        .expect("a free name exists")
}

/// The name of a table, index or constraint as a statement writes it. The
/// only schema is `public`, so a name qualified by another one names nothing
/// that can exist.
pub(super) fn object_name(name: &ObjectName) -> Result<String, PgCompatError> {
    let parts: Vec<&str> = name
        .0
        .iter()
        .filter_map(|part| part.as_ident().map(|ident| ident.value.as_str()))
        .collect();
    let (qualifier, name) = match parts.as_slice() {
        [name] => (None, *name),
        [schema, name] => (Some(*schema), *name),
        _ => return Err(not_supported("a name qualified by a database")),
    };
    if let Some(schema) = qualifier {
        if !schema.eq_ignore_ascii_case("public") {
            return Err(not_supported(format!("the schema \"{schema}\"")));
        }
    }
    graphql_name(name).map(str::to_owned)
}

fn is_serial(data_type: &DataType) -> bool {
    matches!(data_type, DataType::Custom(name, _) if matches!(
        table_name_only(name).to_ascii_lowercase().as_str(),
        "serial" | "serial2" | "serial4" | "serial8" | "smallserial" | "bigserial"
    ))
}

/// A literal a `DEFAULT` names, with its sign applied.
enum Literal {
    Null,
    Boolean(bool),
    Number(String),
    Text(String),
}

/// What a `DEFAULT` expression is once its parentheses and casts are set
/// aside, and the types it is cast to, innermost first.
fn peel(expr: &Expr) -> (&Expr, Vec<&DataType>) {
    let mut casts = Vec::new();
    let mut expr = expr;
    loop {
        match expr {
            Expr::Nested(inner) => expr = inner,
            Expr::Cast {
                expr: inner,
                data_type,
                ..
            } => {
                casts.push(data_type);
                expr = inner;
            }
            _ => break,
        }
    }
    casts.reverse();
    (expr, casts)
}

fn literal(expr: &Expr) -> Option<Literal> {
    match expr {
        Expr::UnaryOp {
            op: UnaryOperator::Plus,
            expr,
        } => match literal(expr)? {
            number @ Literal::Number(_) => Some(number),
            _ => None,
        },
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr,
        } => match literal(expr)? {
            Literal::Number(number) => Some(Literal::Number(
                number
                    .strip_prefix('-')
                    .map_or_else(|| format!("-{number}"), str::to_owned),
            )),
            _ => None,
        },
        Expr::Nested(inner) => literal(inner),
        Expr::Value(value) => match &value.value {
            Value::Null => Some(Literal::Null),
            Value::Boolean(value) => Some(Literal::Boolean(*value)),
            Value::Number(number, _) => Some(Literal::Number(number.to_string())),
            Value::SingleQuotedString(text) => Some(Literal::Text(text.clone())),
            _ => None,
        },
        _ => None,
    }
}

fn graphql_string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// A number as GraphQL writes one: no sign it does not need, a digit on both
/// sides of the point.
fn plain_number(number: &str) -> String {
    let (sign, digits) = match number.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", number.strip_prefix('+').unwrap_or(number)),
    };
    let digits = digits.trim_end_matches('.');
    let digits = if digits.starts_with('.') {
        format!("0{digits}")
    } else {
        digits.to_owned()
    };
    format!("{sign}{digits}")
}

/// `text` as the RFC 3339 timestamp the engine reads, when it is one or a
/// PostgreSQL timestamp that says the same moment: a date alone is midnight,
/// a time with no zone is UTC.
fn timestamp(text: &str) -> Option<String> {
    let text = text.trim();
    let spaced = text.replacen(' ', "T", 1);
    [
        text.to_owned(),
        spaced.clone(),
        format!("{spaced}Z"),
        format!("{text}T00:00:00Z"),
    ]
    .into_iter()
    .find(|candidate| document::rfc3339::parse_rfc3339(candidate).is_some())
}

/// The type of a column as the engine stores it. Types it has no kind of
/// its own for are stored as text.
fn known_kind(data_type: &DataType) -> Option<&'static str> {
    match data_type {
        DataType::Text
        | DataType::Varchar(_)
        | DataType::CharVarying(_)
        | DataType::Character(_)
        | DataType::Char(_) => Some("String"),
        DataType::Integer(_)
        | DataType::Int(_)
        | DataType::Int2(_)
        | DataType::SmallInt(_)
        | DataType::Int4(_)
        | DataType::BigInt(_)
        | DataType::Int8(_) => Some("Int"),
        DataType::Real
        | DataType::Float4
        | DataType::Float(_)
        | DataType::Double(_)
        | DataType::DoublePrecision
        | DataType::Float8 => Some("Float"),
        DataType::Boolean => Some("Boolean"),
        DataType::Timestamp(_, _) | DataType::Date => Some("DateTime"),
        DataType::JSON | DataType::JSONB => Some("JSON"),
        DataType::Bytea => Some("Blob"),
        _ => None,
    }
}

/// `literal` as a value of a field of `kind`, converted as a cast to that
/// type converts it, or `None` when it does not fit one.
fn convert(literal: &Literal, kind: &str) -> Option<Literal> {
    Some(match (kind, literal) {
        (_, Literal::Null) => Literal::Null,
        ("String", Literal::Text(text)) => Literal::Text(text.clone()),
        ("String", Literal::Number(number)) => Literal::Text(plain_number(number)),
        ("String", Literal::Boolean(value)) => Literal::Text(value.to_string()),
        ("Int", Literal::Number(number)) => {
            Literal::Number(plain_number(number).parse::<i64>().ok()?.to_string())
        }
        ("Int", Literal::Text(text)) => {
            Literal::Number(text.trim().parse::<i64>().ok()?.to_string())
        }
        ("Float", Literal::Number(number)) => Literal::Number(float(number)?),
        ("Float", Literal::Text(text)) => Literal::Number(float(text.trim())?),
        ("Boolean", Literal::Boolean(value)) => Literal::Boolean(*value),
        ("Boolean", Literal::Text(text)) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "t" => Literal::Boolean(true),
            "false" | "f" => Literal::Boolean(false),
            _ => return None,
        },
        ("DateTime", Literal::Text(text)) => Literal::Text(timestamp(text)?),
        ("JSON", Literal::Text(text)) => {
            serde_json::from_str::<serde_json::Value>(text).ok()?;
            Literal::Text(text.clone())
        }
        _ => return None,
    })
}

/// `literal` as the `@default` value of a field of `kind`, or `None` when it
/// does not fit one.
fn fit(literal: &Literal, kind: &str) -> Option<Option<String>> {
    Some(match convert(literal, kind)? {
        Literal::Null => None,
        Literal::Boolean(value) => Some(value.to_string()),
        Literal::Number(number) => Some(number),
        Literal::Text(text) => Some(graphql_string(&text)),
    })
}

/// A finite number as the GraphQL float the engine reads.
fn float(text: &str) -> Option<String> {
    let number = text.parse::<f64>().ok()?;
    serde_json::Number::from_f64(number).map(|number| number.to_string())
}

/// `DEFAULT <expr>` as the `@default` value of a field of `kind`, or `None`
/// for `DEFAULT NULL`, which is no default. A cast to another type than the
/// column's is allowed when the value fits both, so the value stored is the
/// one the cast would give.
fn default_value(
    expr: &Expr,
    kind: &str,
    declared: &DataType,
) -> Result<Option<String>, PgCompatError> {
    let unfit = |why: &str| {
        PgCompatError::NotSupported(format!(
            "DEFAULT {expr} {why}: only a literal that fits the column is supported over the Postgres wire protocol"
        ))
    };
    let (inner, casts) = peel(expr);
    let Some(mut literal) = literal(inner) else {
        return Err(unfit("is not a literal"));
    };
    for cast in casts.into_iter().filter(|cast| *cast != declared) {
        let Some(cast_kind) = known_kind(cast) else {
            return Err(unfit(&format!("casts to {cast}, which it cannot check")));
        };
        let Some(converted) = convert(&literal, cast_kind) else {
            return Err(unfit(&format!(
                "does not fit the type {cast} it is cast to"
            )));
        };
        literal = converted;
    }
    fit(&literal, kind).ok_or_else(|| unfit(&format!("does not fit a column of type {kind}")))
}

/// What a column definition asks for beside its name and type.
struct ColumnRules {
    not_null: bool,
    default: Option<String>,
    primary: bool,
    unique: Option<Option<String>>,
    foreign_key: Option<ParsedForeignKey>,
}

/// A constraint that may be deferred is checked as each statement ends, as
/// the engine checks every rule, so a request to defer it is refused; so is
/// one that is not to be enforced, which the engine always does.
fn refuse_characteristics(
    characteristics: &Option<ConstraintCharacteristics>,
) -> Result<(), PgCompatError> {
    let Some(characteristics) = characteristics else {
        return Ok(());
    };
    if characteristics.deferrable == Some(true)
        || characteristics.initially == Some(DeferrableInitial::Deferred)
    {
        return Err(not_supported("a deferrable constraint"));
    }
    if characteristics.enforced == Some(false) {
        return Err(not_supported("a constraint that is NOT ENFORCED"));
    }
    Ok(())
}

/// A collation the engine has: its byte order, which is PostgreSQL's `C`.
fn refuse_collation(name: &ObjectName) -> Result<(), PgCompatError> {
    let parts: Vec<&str> = name
        .0
        .iter()
        .map(|part| part.as_ident().map_or("", |ident| ident.value.as_str()))
        .collect();
    let (schema, collation) = match parts.as_slice() {
        [collation] => (None, *collation),
        [schema, collation] => (Some(*schema), *collation),
        _ => return Err(not_supported(format!("the collation {name}"))),
    };
    let builtin = schema.is_none_or(|schema| schema.eq_ignore_ascii_case("pg_catalog"));
    if builtin && (collation.eq_ignore_ascii_case("default") || collation == "C") {
        return Ok(());
    }
    Err(not_supported(format!("the collation {name}")))
}

fn refuse_array(data_type: &DataType) -> Result<(), PgCompatError> {
    match data_type {
        DataType::Array(_) => Err(not_supported("array column types")),
        _ => Ok(()),
    }
}

fn column_rules(table: &str, column: &ColumnDef, kind: &str) -> Result<ColumnRules, PgCompatError> {
    let mut rules = ColumnRules {
        not_null: false,
        default: None,
        primary: false,
        unique: None,
        foreign_key: None,
    };
    let (mut nullability, mut defaulted) = (None, false);
    for ColumnOptionDef { name, option } in &column.options {
        match option {
            ColumnOption::Null | ColumnOption::NotNull => {
                let not_null = matches!(option, ColumnOption::NotNull);
                if nullability.is_some_and(|earlier| earlier != not_null) {
                    return Err(not_supported(format!(
                        "conflicting NULL and NOT NULL on the column \"{}\"",
                        column.name.value
                    )));
                }
                nullability = Some(not_null);
                rules.not_null = not_null;
            }
            ColumnOption::Comment(_) => {}
            ColumnOption::Collation(name) => refuse_collation(name)?,
            ColumnOption::Default(expr) => {
                if std::mem::replace(&mut defaulted, true) {
                    return Err(not_supported(format!(
                        "more than one DEFAULT on the column \"{}\"",
                        column.name.value
                    )));
                }
                rules.default = default_value(expr, kind, &column.data_type)?;
            }
            ColumnOption::Unique {
                is_primary: true,
                characteristics,
            } => {
                refuse_characteristics(characteristics)?;
                if std::mem::replace(&mut rules.primary, true) {
                    return Err(not_supported(format!(
                        "more than one PRIMARY KEY on the column \"{}\"",
                        column.name.value
                    )));
                }
            }
            ColumnOption::Unique {
                is_primary: false,
                characteristics,
            } => {
                refuse_characteristics(characteristics)?;
                if rules.unique.is_some() {
                    return Err(not_supported(format!(
                        "more than one UNIQUE on the column \"{}\"",
                        column.name.value
                    )));
                }
                rules.unique = Some(name.as_ref().map(|name| name.value.clone()));
            }
            ColumnOption::ForeignKey {
                foreign_table,
                referred_columns,
                on_delete,
                characteristics,
                ..
            } => {
                refuse_characteristics(characteristics)?;
                refuse_listed(referred_columns)?;
                if rules.foreign_key.is_some() {
                    return Err(not_supported(format!(
                        "more than one REFERENCES on the column \"{}\"",
                        column.name.value
                    )));
                }
                let to_table = object_name(foreign_table)?;
                let to_column = referred_columns
                    .first()
                    .map(|c| c.value.clone())
                    .unwrap_or_else(|| "id".to_string());
                let cascade = cascade_action(on_delete, 1, referred_columns.len())?;
                let constraint_name = format!("{}_{}_{}_fk", table, column.name.value, to_table);
                rules.foreign_key = Some(ParsedForeignKey {
                    constraint_name,
                    from_column: column.name.value.clone(),
                    to_table,
                    to_column,
                    on_delete_cascade: cascade,
                });
            }
            ColumnOption::Check(_) => return Err(not_supported("CHECK")),
            ColumnOption::Generated { .. } | ColumnOption::Identity(_) => {
                return Err(not_supported("GENERATED and IDENTITY columns"))
            }
            other => return Err(not_supported(format!("the column option {other}"))),
        }
    }
    Ok(rules)
}

/// A key the table declares: its constraint name, if it has one, and its
/// columns.
struct Key {
    name: Option<String>,
    columns: Vec<String>,
}

pub(super) fn translate_create_table(
    ct: &sqlparser::ast::CreateTable,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = object_name(&ct.name)?;
    if ct.temporary || ct.or_replace || ct.external {
        return Err(not_supported("TEMPORARY, EXTERNAL and OR REPLACE tables"));
    }
    if ct.partition_by.is_some() {
        return Err(not_supported("PARTITION BY"));
    }
    if ct.on_commit.is_some() {
        return Err(not_supported("ON COMMIT"));
    }
    if ct.query.is_some() || ct.like.is_some() || ct.clone.is_some() {
        return Err(not_supported("CREATE TABLE AS, LIKE and CLONE"));
    }

    let mut fields: Vec<(String, &'static str, bool, Option<String>)> = Vec::new();
    let mut primary: Option<Vec<String>> = None;
    let mut uniques: Vec<Key> = Vec::new();
    let mut inline_fks = Vec::new();

    for col in &ct.columns {
        graphql_name(&col.name.value)?;
        if is_serial(&col.data_type) {
            return Err(not_supported("SERIAL columns"));
        }
        refuse_array(&col.data_type)?;
        let kind = sql_type_to_defra(&col.data_type);
        let rules = column_rules(&table_name, col, kind)?;
        if rules.primary {
            if primary.is_some() {
                return Err(PgCompatError::MultiplePrimaryKeys(table_name));
            }
            primary = Some(vec![col.name.value.clone()]);
        }
        if let Some(name) = rules.unique {
            uniques.push(Key {
                name,
                columns: vec![col.name.value.clone()],
            });
        }
        inline_fks.extend(rules.foreign_key);
        fields.push((col.name.value.clone(), kind, rules.not_null, rules.default));
    }

    for constraint in &ct.constraints {
        match constraint {
            TableConstraint::PrimaryKey {
                columns,
                characteristics,
                ..
            } => {
                refuse_characteristics(characteristics)?;
                if primary.is_some() {
                    return Err(PgCompatError::MultiplePrimaryKeys(table_name));
                }
                primary = Some(columns.iter().map(|c| c.value.clone()).collect());
            }
            TableConstraint::Unique {
                name,
                index_name,
                columns,
                nulls_distinct,
                characteristics,
                ..
            } => {
                refuse_characteristics(characteristics)?;
                if matches!(
                    nulls_distinct,
                    sqlparser::ast::NullsDistinctOption::NotDistinct
                ) {
                    return Err(not_supported("UNIQUE NULLS NOT DISTINCT"));
                }
                uniques.push(Key {
                    name: name
                        .as_ref()
                        .or(index_name.as_ref())
                        .map(|n| n.value.clone()),
                    columns: columns.iter().map(|c| c.value.clone()).collect(),
                });
            }
            TableConstraint::ForeignKey {
                columns,
                foreign_table,
                referred_columns,
                on_delete,
                name,
                characteristics,
                ..
            } => {
                refuse_characteristics(characteristics)?;
                refuse_listed(columns.iter().chain(referred_columns))?;
                if let Some(from_col) = columns.first() {
                    let to_table = object_name(foreign_table)?;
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
            TableConstraint::Check { .. } => return Err(not_supported("CHECK")),
            other => return Err(not_supported(format!("the constraint {other}"))),
        }
    }

    if fields.is_empty() {
        return Err(PgCompatError::UnsupportedSql(
            "CREATE TABLE requires at least one column".into(),
        ));
    }
    for foreign_key in &inline_fks {
        refuse_foreign_key(foreign_key)?;
    }

    let declared = |column: &String| fields.iter().any(|(name, ..)| name == column);
    let keys = primary
        .iter()
        .chain(uniques.iter().map(|key| &key.columns))
        .flatten();
    for column in keys {
        graphql_name(column)?;
        if !declared(column) {
            return Err(PgCompatError::UndefinedColumn(column.clone()));
        }
    }
    if let Some(columns) = &primary {
        for (name, _, not_null, _) in &mut fields {
            if columns.contains(name) {
                *not_null = true;
            }
        }
    }

    let mut indexes = Vec::with_capacity(uniques.len() + 1);
    if let Some(columns) = &primary {
        indexes.push(IndexSpec::over(
            IndexName::Derived(format!("{table_name}_pkey")),
            columns,
            true,
        ));
    }
    for key in &uniques {
        let name = match &key.name {
            Some(name) => IndexName::Given(graphql_name(name).map(str::to_owned)?),
            None => IndexName::Derived(derived_name(&table_name, &key.columns, "key")),
        };
        indexes.push(IndexSpec::over(name, &key.columns, true));
    }

    let body = fields
        .iter()
        .map(|(name, kind, not_null, default)| {
            let bang = if *not_null { "!" } else { "" };
            match default {
                Some(value) => format!("{name}: {kind}{bang} @default(value: {value})"),
                None => format!("{name}: {kind}{bang}"),
            }
        })
        .collect::<Vec<_>>()
        .join("\n  ");
    Ok(SqlStatement::CreateTable {
        body,
        table_name,
        if_not_exists: ct.if_not_exists,
        indexes,
        inline_foreign_keys: inline_fks,
    })
}

/// The definition of the table `table` with fields `body`, whose keys are
/// `indexes`, as the engine reads it.
pub(crate) fn create_table_sdl(table: &str, body: &str, indexes: &[IndexSpec]) -> String {
    let directives: String = indexes
        .iter()
        .map(|index| format!(" {}", index_directive(index)))
        .collect();
    format!("type {table}{directives} {{\n  {body}\n}}")
}

/// The `@index` directive that defines `index` in SDL.
fn index_directive(index: &IndexSpec) -> String {
    let includes = index
        .columns
        .iter()
        .map(|column| match column.descending {
            true => format!("{{field: \"{}\", direction: DESC}}", column.name),
            false => format!("{{field: \"{}\"}}", column.name),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "@index(name: {}, unique: {}, includes: [{includes}])",
        graphql_string(index.name.text()),
        index.unique
    )
}

pub(super) fn translate_create_index(
    ci: &sqlparser::ast::CreateIndex,
) -> Result<SqlStatement, PgCompatError> {
    let table_name = object_name(&ci.table_name)?;
    if ci
        .using
        .as_ref()
        .is_some_and(|method| !method.value.eq_ignore_ascii_case("btree"))
    {
        return Err(not_supported("an index method other than btree"));
    }
    if ci.predicate.is_some() {
        return Err(not_supported("a partial index"));
    }
    if !ci.include.is_empty() {
        return Err(not_supported("INCLUDE columns"));
    }
    if !ci.with.is_empty() {
        return Err(not_supported("index storage parameters"));
    }
    if ci.nulls_distinct == Some(false) {
        return Err(not_supported("NULLS NOT DISTINCT"));
    }
    let mut columns = Vec::with_capacity(ci.columns.len());
    for column in &ci.columns {
        let Expr::Identifier(ident) = &column.expr else {
            return Err(not_supported("an expression index"));
        };
        if column.options.nulls_first.is_some() || column.with_fill.is_some() {
            return Err(not_supported("NULLS FIRST and NULLS LAST in an index"));
        }
        columns.push(IndexColumn {
            name: graphql_name(&ident.value)?.to_owned(),
            descending: column.options.asc == Some(false),
        });
    }
    let name = match &ci.name {
        Some(name) => IndexName::Given(object_name(name)?),
        None => {
            let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
            IndexName::Derived(derived_name(&table_name, &names, "idx"))
        }
    };
    Ok(SqlStatement::CreateIndex {
        table_name,
        index: IndexSpec {
            name,
            columns,
            unique: ci.unique,
        },
        if_not_exists: ci.if_not_exists,
    })
}

/// How a `DROP` asks to be carried out, beyond the objects it names.
pub(super) struct DropOptions {
    pub cascade: bool,
    pub purge: bool,
    pub temporary: bool,
}

pub(super) fn translate_drop(
    object_type: &ObjectType,
    if_exists: bool,
    names: &[ObjectName],
    options: DropOptions,
) -> Result<SqlStatement, PgCompatError> {
    if options.purge || options.temporary {
        return Err(not_supported("DROP with PURGE or TEMPORARY"));
    }
    let names = names
        .iter()
        .map(object_name)
        .collect::<Result<Vec<_>, _>>()?;
    match object_type {
        ObjectType::Table => Ok(SqlStatement::DropTable {
            names,
            if_exists,
            cascade: options.cascade,
        }),
        ObjectType::Index => Ok(SqlStatement::DropIndex { names, if_exists }),
        other => Err(not_supported(format!("DROP {other}"))),
    }
}

pub(super) fn translate_alter_table(
    name: &ObjectName,
    if_exists: bool,
    operations: &[AlterTableOperation],
) -> Result<SqlStatement, PgCompatError> {
    let table_name = object_name(name)?;
    let mut foreign_keys = Vec::new();
    let mut steps = Vec::new();

    for op in operations {
        match op {
            AlterTableOperation::AddConstraint(TableConstraint::ForeignKey {
                columns,
                foreign_table,
                referred_columns,
                on_delete,
                name: constraint_name_opt,
                characteristics,
                ..
            }) => {
                refuse_characteristics(characteristics)?;
                refuse_listed(columns.iter().chain(referred_columns))?;
                if let Some(from_col) = columns.first() {
                    let to_table = object_name(foreign_table)?;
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
            AlterTableOperation::AddConstraint(TableConstraint::Unique {
                name,
                index_name,
                columns,
                nulls_distinct,
                characteristics,
                ..
            }) => {
                refuse_characteristics(characteristics)?;
                if matches!(
                    nulls_distinct,
                    sqlparser::ast::NullsDistinctOption::NotDistinct
                ) {
                    return Err(not_supported("UNIQUE NULLS NOT DISTINCT"));
                }
                let columns: Vec<String> = columns.iter().map(|c| c.value.clone()).collect();
                for column in &columns {
                    graphql_name(column)?;
                }
                let name = match name.as_ref().or(index_name.as_ref()) {
                    Some(name) => IndexName::Given(graphql_name(&name.value)?.to_owned()),
                    None => IndexName::Derived(derived_name(&table_name, &columns, "key")),
                };
                steps.push(AlterStep::AddUnique(IndexSpec::over(name, &columns, true)));
            }
            AlterTableOperation::AddColumn {
                if_not_exists,
                column_def,
                column_position,
                ..
            } => {
                if column_position.is_some() {
                    return Err(not_supported("a column position"));
                }
                graphql_name(&column_def.name.value)?;
                if is_serial(&column_def.data_type) {
                    return Err(not_supported("SERIAL columns"));
                }
                refuse_array(&column_def.data_type)?;
                let kind = sql_type_to_defra(&column_def.data_type);
                let mut unique = None;
                let mut nullable = false;
                for ColumnOptionDef { name, option } in &column_def.options {
                    match option {
                        ColumnOption::Null => nullable = true,
                        ColumnOption::Comment(_) => {}
                        ColumnOption::Collation(name) => refuse_collation(name)?,
                        ColumnOption::NotNull => {
                            if nullable {
                                return Err(not_supported(format!(
                                    "conflicting NULL and NOT NULL on the column \"{}\"",
                                    column_def.name.value
                                )));
                            }
                            return Err(PgCompatError::NotSupported(
                                "adding a NOT NULL column is not supported over the Postgres wire protocol: the rows already stored have no value for it".into(),
                            ))
                        }
                        ColumnOption::Default(_) => {
                            return Err(PgCompatError::NotSupported(
                                "adding a column with a DEFAULT is not supported over the Postgres wire protocol: the rows already stored would not take it".into(),
                            ))
                        }
                        ColumnOption::Unique {
                            is_primary: false,
                            characteristics,
                        } => {
                            refuse_characteristics(characteristics)?;
                            let columns = vec![column_def.name.value.clone()];
                            let index_name = match name {
                                Some(name) => IndexName::Given(graphql_name(&name.value)?.to_owned()),
                                None => IndexName::Derived(derived_name(&table_name, &columns, "key")),
                            };
                            if unique.is_some() {
                                return Err(not_supported(format!(
                                    "more than one UNIQUE on the column \"{}\"",
                                    column_def.name.value
                                )));
                            }
                            unique = Some(IndexSpec::over(index_name, &columns, true));
                        }
                        ColumnOption::Unique {
                            is_primary: true, ..
                        } => return Err(not_supported("adding a PRIMARY KEY column")),
                        ColumnOption::ForeignKey { .. } => {
                            return Err(not_supported(
                                "a REFERENCES column option in ALTER TABLE: use ADD FOREIGN KEY",
                            ))
                        }
                        ColumnOption::Check(_) => return Err(not_supported("CHECK")),
                        ColumnOption::Generated { .. } | ColumnOption::Identity(_) => {
                            return Err(not_supported("GENERATED and IDENTITY columns"))
                        }
                        other => return Err(not_supported(format!("the column option {other}"))),
                    }
                }
                let patch = serde_json::json!([{
                    "op": "add",
                    "path": format!("/{table_name}/Fields/-"),
                    "value": {"Name": column_def.name.value, "Kind": kind},
                }])
                .to_string();
                steps.push(AlterStep::AddColumn {
                    name: column_def.name.value.clone(),
                    patch,
                    if_not_exists: *if_not_exists,
                    unique,
                });
            }
            other => return Err(not_supported(format!("ALTER TABLE {other}"))),
        }
    }

    for foreign_key in &foreign_keys {
        refuse_foreign_key(foreign_key)?;
    }

    Ok(SqlStatement::AlterTable {
        table_name,
        if_exists,
        foreign_keys,
        steps,
    })
}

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

fn sql_type_to_defra(dt: &DataType) -> &'static str {
    known_kind(dt).unwrap_or("String")
}
