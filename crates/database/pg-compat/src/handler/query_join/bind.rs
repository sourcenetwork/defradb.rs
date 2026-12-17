use pgwire::api::results::{FieldFormat, FieldInfo};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};

use crate::bridge::join::{JoinField, JoinOutput, JoinSelection};
use crate::bridge::{AggFunc, AggregateExpr, JoinClause};
use crate::types::field_kind_to_pg_type;

use super::{join_fields, pg_error, JoinColumn, JoinSource};

pub(super) struct BoundJoin<'query> {
    pub left_source: usize,
    pub left_col: &'query str,
    pub right_col: &'query str,
    pub right_is_text: bool,
    pub clause: &'query JoinClause,
}

pub(super) struct JoinPlan<'query> {
    pub joins: Vec<BoundJoin<'query>>,
    pub columns: Vec<JoinColumn<'query>>,
    pub aggregates: Vec<BoundJoinAggregate<'query>>,
    pub fields: Vec<FieldInfo>,
    /// A grouped output emits either a key slot or an aggregate slot.
    pub group_slots: Vec<GroupSlot>,
}

pub(super) struct BoundJoinAggregate<'query> {
    pub func: AggFunc,
    pub operand: Option<JoinColumn<'query>>,
    pub pg_type: Type,
    pub distinct: bool,
}

pub(super) enum GroupSlot {
    Key(usize),
    Aggregate(usize),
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
        let mut aggregates = Vec::new();
        if !selection.group_columns.is_empty() {
            let keys = selection
                .group_columns
                .iter()
                .map(|key| group_key(sources, &columns, key))
                .collect::<PgWireResult<Vec<_>>>()?;
            group_slots.reserve(columns.len() + selection.group_aggregates.len());
            for column in &columns {
                let slot = keys.iter().position(|key| key.source == column.source && key.field == column.field).ok_or_else(|| pg_error("42803", format!("column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function", column.field)))?;
                group_slots.push(GroupSlot::Key(slot));
            }
            for (prior, (item, aggregate)) in selection.group_aggregates.iter().enumerate() {
                // One wildcard before an aggregate can stand for many slots.
                let position = prior + columns.partition_point(|column| column.item < *item);
                let bound =
                    bind_aggregate(sources, &aggregate.aggregate, aggregate.table.as_deref())?;
                fields.insert(
                    position,
                    FieldInfo::new(
                        aggregate.aggregate.alias.clone(),
                        None,
                        None,
                        bound.pg_type.clone(),
                        FieldFormat::Text,
                    ),
                );
                group_slots.insert(position, GroupSlot::Aggregate(prior));
                aggregates.push(bound);
            }
            columns = keys;
        }
        Ok(Self {
            joins,
            columns,
            aggregates,
            fields,
            group_slots,
        })
    }
}

fn bind_aggregate<'query>(
    sources: &[JoinSource<'_>],
    aggregate: &'query AggregateExpr,
    table: Option<&str>,
) -> PgWireResult<BoundJoinAggregate<'query>> {
    let operand = match aggregate.field.as_deref() {
        Some(field) => {
            let source = if let Some(table) = table {
                qualified_source(sources, table, field)?
            } else {
                unqualified_source(sources, field)?.unwrap_or(0)
            };
            let pg_type = field_type(&sources[source], field)?;
            Some(JoinColumn {
                item: 0,
                source,
                field,
                alias: field,
                pg_type,
            })
        }
        None if aggregate.func == AggFunc::Count => None,
        None => {
            return Err(pg_error(
                "42803",
                format!(
                    "aggregate function requires a column argument: {}",
                    aggregate.alias
                ),
            ))
        }
    };
    let operand_type = operand.as_ref().map(|column| &column.pg_type);
    let pg_type = match aggregate.func {
        AggFunc::Count => Type::INT8,
        AggFunc::Avg => Type::FLOAT8,
        AggFunc::Sum if matches!(operand_type, Some(ty) if *ty == Type::FLOAT4 || *ty == Type::FLOAT8) => {
            Type::FLOAT8
        }
        AggFunc::Sum => Type::INT8,
        AggFunc::Min | AggFunc::Max => operand_type.cloned().unwrap_or(Type::TEXT),
    };
    Ok(BoundJoinAggregate {
        func: aggregate.func.clone(),
        operand,
        pg_type,
        distinct: aggregate.distinct,
    })
}

fn ambiguous(name: &str) -> PgWireError {
    pg_error("42702", format!("column reference \"{name}\" is ambiguous"))
}

fn qualified_source(sources: &[JoinSource<'_>], table: &str, field: &str) -> PgWireResult<usize> {
    let by_alias = sources.iter().any(|source| source.alias == table);
    let mut matches = sources.iter().enumerate().filter(|(_, source)| {
        if by_alias {
            source.alias == table
        } else {
            source.collection.name == table
        }
    });
    let (source, _) = matches
        .next()
        .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
    if matches.next().is_some() {
        return Err(ambiguous(&format!("{table}.{field}")));
    }
    Ok(source)
}

fn field_type(source: &JoinSource<'_>, field: &str) -> PgWireResult<Type> {
    let collection = &source.collection;
    collection
        .field_by_name(field)
        .map(|description| field_kind_to_pg_type(&description.kind))
        .ok_or_else(|| {
            pg_error(
                "XX000",
                format!(
                    "Cannot query field \"{field}\" on type \"{}\".",
                    collection.name
                ),
            )
        })
}

fn unqualified_source(sources: &[JoinSource<'_>], field: &str) -> PgWireResult<Option<usize>> {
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

fn bind_joins<'query>(
    sources: &[JoinSource<'_>],
    joins: &'query [JoinClause],
) -> PgWireResult<Vec<BoundJoin<'query>>> {
    let mut bound = Vec::with_capacity(joins.len());
    for (index, clause) in joins.iter().enumerate() {
        let right_source = index + 1;
        let visible = &sources[..=right_source];
        let resolve = |key: &JoinField| {
            key.table
                .as_deref()
                .map(|table| {
                    if table == clause.alias {
                        Ok(right_source)
                    } else {
                        qualified_source(visible, table, &key.field)
                    }
                })
                .transpose()
        };
        let left = resolve(&clause.left)?;
        let right = resolve(&clause.right)?;
        let (prior, left_col, right_col) = match (left, right) {
            (Some(a), Some(b)) if (a == right_source) == (b == right_source) => {
                return Err(pg_error(
                    "42601",
                    "JOIN condition must reference both sides".into(),
                ));
            }
            (Some(a), _) if a == right_source => (right, &clause.right.field, &clause.left.field),
            (None, Some(b)) if b != right_source => {
                (right, &clause.right.field, &clause.left.field)
            }
            _ => (left, &clause.left.field, &clause.right.field),
        };
        let left_source = match prior {
            Some(source) => source,
            None => unqualified_source(&sources[..right_source], left_col)?.unwrap_or(0),
        };
        field_type(&sources[left_source], left_col)?;
        let right_is_text = field_type(&sources[right_source], right_col)? == Type::TEXT;
        bound.push(BoundJoin {
            left_source,
            left_col,
            right_col,
            right_is_text,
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
