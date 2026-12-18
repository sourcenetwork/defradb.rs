use pgwire::api::results::{FieldFormat, FieldInfo};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};

use crate::bridge::join::{JoinField, JoinOutput, JoinQualifier, JoinSelection};
use crate::bridge::{AggFunc, JoinClause};
use crate::encode::pg_type_name;
use crate::types::field_kind_to_pg_type;

use super::{join_fields, pg_error, JoinColumn, JoinSource};

pub(super) struct BoundJoin<'query> {
    pub left_source: usize,
    pub left_col: &'query str,
    pub right_col: &'query str,
    pub datetime_key: bool,
    pub clause: &'query JoinClause,
}

pub(super) struct JoinPlan<'query> {
    pub joins: Vec<BoundJoin<'query>>,
    pub columns: Vec<JoinColumn<'query>>,
    pub fields: Vec<FieldInfo>,
    /// A grouped output emits either a key slot or the aggregate count.
    pub group_slots: Vec<Option<usize>>,
}

impl<'query> JoinPlan<'query> {
    pub fn bind(
        sources: &'query [JoinSource<'_>],
        selection: &'query JoinSelection,
    ) -> PgWireResult<Self> {
        let joins = bind_joins(sources, &selection.joins)?;
        let mut columns = projection(sources, &selection.output)?;
        let mut fields = join_fields(&columns);
        let mut group_slots = Vec::new();
        if !selection.group_columns.is_empty() {
            let keys = selection
                .group_columns
                .iter()
                .map(|key| group_key(sources, &columns, key))
                .collect::<PgWireResult<Vec<_>>>()?;
            group_slots.reserve(columns.len() + selection.group_aggregates.len());
            for column in &columns {
                let slot = keys.iter().position(|key| key.source == column.source && key.field == column.field).ok_or_else(|| pg_error("42803", format!("column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function", column.field)))?;
                group_slots.push(Some(slot));
            }
            for (prior, (item, aggregate)) in selection.group_aggregates.iter().enumerate() {
                // One wildcard before an aggregate can stand for many slots.
                let position = prior + columns.partition_point(|column| column.item < item - prior);
                let pg_type = if aggregate.func == AggFunc::Avg {
                    Type::FLOAT8
                } else {
                    Type::INT8
                };
                fields.insert(
                    position,
                    FieldInfo::new(
                        aggregate.alias.clone(),
                        None,
                        None,
                        pg_type,
                        FieldFormat::Text,
                    ),
                );
                group_slots.insert(position, None);
            }
            columns = keys;
        }
        Ok(Self {
            joins,
            columns,
            fields,
            group_slots,
        })
    }
}

fn ambiguous(name: &str) -> PgWireError {
    pg_error("42702", format!("column reference \"{name}\" is ambiguous"))
}

pub(super) fn qualified_source<T>(
    sources: &[JoinSource<'_>],
    qualifier: &JoinQualifier<T>,
    field: &str,
) -> PgWireResult<usize>
where
    T: AsRef<str>,
{
    let missing = |name: &str| pg_error("42P01", format!("relation \"{name}\" does not exist"));
    let table = match qualifier {
        JoinQualifier::Table(table) => table.as_ref(),
        JoinQualifier::UnknownSchema(name) => return Err(missing(name)),
    };
    let by_alias = sources.iter().any(|source| source.alias == table);
    let mut matches = sources.iter().enumerate().filter(|(_, source)| {
        if by_alias {
            source.alias == table
        } else {
            source.collection.name == table
        }
    });
    let (source, _) = matches.next().ok_or_else(|| missing(table))?;
    if matches.next().is_some() {
        return Err(ambiguous(&format!("{table}.{field}")));
    }
    Ok(source)
}

fn field_type(source: &JoinSource<'_>, field: &str) -> PgWireResult<Type> {
    Ok(field_kind_to_pg_type(&resolve_field(source, field)?.kind))
}

pub(super) fn resolve_field<'a>(
    source: &'a JoinSource<'_>,
    field: &str,
) -> PgWireResult<&'a schema::FieldDescription> {
    let collection = &source.collection;
    collection.field_by_name(field).ok_or_else(|| {
        pg_error(
            "XX000",
            format!(
                "Cannot query field \"{field}\" on type \"{}\".",
                collection.name
            ),
        )
    })
}

pub(super) fn unqualified_source(
    sources: &[JoinSource<'_>],
    field: &str,
) -> PgWireResult<Option<usize>> {
    let mut matches = sources
        .iter()
        .enumerate()
        .filter(|(_, source)| source.collection.field_by_name(field).is_some());
    let source = matches.next().map(|(index, _)| index);
    if matches.next().is_some() {
        return Err(ambiguous(field));
    }
    Ok(source)
}

fn invalid_join_keys() -> PgWireError {
    pg_error(
        "42601",
        "unsupported SQL: JOIN ON requires equality between keys of the new and a prior input"
            .into(),
    )
}

fn bind_joins<'query>(
    sources: &[JoinSource<'_>],
    joins: &'query [JoinClause],
) -> PgWireResult<Vec<BoundJoin<'query>>> {
    let mut bound = Vec::with_capacity(joins.len());
    for (index, clause) in joins.iter().enumerate() {
        let right_source = index + 1;
        let visible = &sources[..=right_source];
        let resolve = |key: &JoinField| match &key.table {
            Some(JoinQualifier::Table(table)) if table == &clause.alias => Ok(right_source),
            Some(table) => qualified_source(visible, table, &key.field),
            // Resolve both operands before choosing a direction. An ambiguous
            // name cannot be disambiguated by assuming the other side owns it.
            None => unqualified_source(visible, &key.field)?.ok_or_else(invalid_join_keys),
        };
        let left = resolve(&clause.left)?;
        let right = resolve(&clause.right)?;
        let (left_source, left_col, right_col) = match (left == right_source, right == right_source)
        {
            (false, true) => (left, &clause.left.field, &clause.right.field),
            (true, false) => (right, &clause.right.field, &clause.left.field),
            _ => return Err(invalid_join_keys()),
        };
        // Report operator errors in SQL operand order, not fetch order.
        let left_type = field_type(&sources[left], &clause.left.field)?;
        let right_type = field_type(&sources[right], &clause.right.field)?;
        let numeric = |ty: &Type| matches!(*ty, Type::INT8 | Type::FLOAT4 | Type::FLOAT8);
        if left_type != right_type && !(numeric(&left_type) && numeric(&right_type)) {
            return Err(pg_error(
                "42883",
                format!(
                    "operator does not exist: {} = {}",
                    pg_type_name(&left_type),
                    pg_type_name(&right_type),
                ),
            ));
        }
        if left_type == Type::JSONB {
            return Err(pg_error(
                "0A000",
                "JOIN ON does not support jsonb equality".into(),
            ));
        }
        bound.push(BoundJoin {
            left_source,
            left_col,
            right_col,
            datetime_key: left_type == Type::TIMESTAMPTZ,
            clause,
        });
    }
    Ok(bound)
}

/// Resolve every SELECT item, including those that a zero-row page never reads.
pub(super) fn projection<'query>(
    sources: &'query [JoinSource<'_>],
    output: &'query [JoinOutput],
) -> PgWireResult<Vec<JoinColumn<'query>>> {
    let mut columns = Vec::with_capacity(output.len());
    for (item, output) in output.iter().enumerate() {
        let (source, field, alias) = match output {
            JoinOutput::Wildcard => {
                for source in 0..sources.len() {
                    expand_wildcard(&mut columns, sources, item, source);
                }
                continue;
            }
            JoinOutput::QualifiedWildcard(table) => {
                let source = qualified_source(sources, table, "*")?;
                expand_wildcard(&mut columns, sources, item, source);
                continue;
            }
            JoinOutput::Field {
                table,
                field,
                alias,
            } => {
                let source = match table {
                    Some(table) => qualified_source(sources, table, field)?,
                    None => unqualified_source(sources, field)?.unwrap_or(0),
                };
                (source, field.as_str(), alias.as_str())
            }
        };
        columns.push(JoinColumn {
            item,
            source,
            field,
            alias,
            pg_type: field_type(&sources[source], field)?,
        });
    }
    Ok(columns)
}

fn expand_wildcard<'query>(
    columns: &mut Vec<JoinColumn<'query>>,
    sources: &'query [JoinSource<'_>],
    item: usize,
    source: usize,
) {
    columns.extend(
        sources[source]
            .collection
            .fields
            .iter()
            .filter(|f| f.kind.is_scalar())
            .map(|f| JoinColumn {
                item,
                source,
                field: &f.name,
                alias: &f.name,
                pg_type: field_kind_to_pg_type(&f.kind),
            }),
    );
}

fn group_key<'query>(
    sources: &[JoinSource<'_>],
    columns: &[JoinColumn<'query>],
    key: &'query JoinField,
) -> PgWireResult<JoinColumn<'query>> {
    let field = &key.field;
    let source = if let Some(table) = &key.table {
        qualified_source(sources, table, field)?
    } else if let Some(source) = unqualified_source(sources, field)? {
        source
    } else {
        // GROUP BY may use an output alias only when no input field owns the name.
        let mut aliases = columns.iter().filter(|column| column.alias == field);
        if let Some(column) = aliases.next() {
            if aliases.any(|other| other.source != column.source || other.field != column.field) {
                return Err(ambiguous(field));
            }
            return Ok(column.clone());
        }
        0
    };
    Ok(JoinColumn {
        item: 0,
        source,
        field,
        alias: field,
        pg_type: field_type(&sources[source], field)?,
    })
}
