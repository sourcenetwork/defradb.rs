use std::sync::Arc;

use pgwire::api::results::{FieldFormat, FieldInfo};
use pgwire::api::Type;
use pgwire::error::PgWireResult;
use schema::{CollectionVersion, FieldKind, ScalarKind};
use serde_json::Value;

use super::{pg_error, predicate, JoinItem, JoinPlan};
use crate::bridge::expr::Filter;
use crate::bridge::graphql_name;
use crate::bridge::join::{JoinColumn, JoinTable};
use crate::bridge::{AggFunc, JoinType};
use crate::encode::pg_type_name;
use crate::error::PgCompatError;
use crate::handler::translation_error;
use crate::types::field_kind_to_pg_type;

pub(super) enum Projection<'plan> {
    Grouped(GroupedJoin<'plan>),
    Rows(Vec<FieldInfo>),
}

impl Projection<'_> {
    pub fn into_fields(self) -> Vec<FieldInfo> {
        match self {
            Self::Grouped(group) => group.fields,
            Self::Rows(fields) => fields,
        }
    }
}

pub(super) struct BoundJoin<'plan> {
    pub plan: &'plan JoinPlan,
    pub on: Vec<OnTypes>,
    pub projection: Projection<'plan>,
    pub filters: Vec<Vec<Filter<'plan>>>,
    pub blobs: Vec<Vec<String>>,
}

pub(super) struct OnTypes {
    pub left: Type,
    pub right: Type,
}

impl OnTypes {
    fn check(left: &Column<'_>, right: &Column<'_>) -> PgWireResult<()> {
        let numeric_or_json = |column: &Column<'_>| {
            column.kind.is_some()
                && matches!(
                    column.ty,
                    Type::INT8 | Type::FLOAT4 | Type::FLOAT8 | Type::JSONB
                )
        };
        if left.ty != right.ty && !(numeric_or_json(left) && numeric_or_json(right)) {
            return Err(pg_error(
                "42883",
                format!(
                    "operator does not exist: {} = {}",
                    pg_type_name(&left.ty),
                    pg_type_name(&right.ty)
                ),
            ));
        }
        // Array and relation fields use the JSONB wire type too, but they
        // are not scalar JSON keys.
        if left.kind.is_none() || right.kind.is_none() {
            return Err(pg_error(
                "0A000",
                "JOIN ON does not support jsonb equality".into(),
            ));
        }
        Ok(())
    }
}

// Expand before grouping so every occurrence has the same ordered slots in
// Describe and Execute, even if its fetch returns no documents.
fn expand_wildcards(
    projection: &mut Vec<JoinItem>,
    schemas: &[Arc<CollectionVersion>],
) -> PgWireResult<()> {
    // RowDescription and DataRow both carry a signed 16-bit field count.
    let check_width = |width: usize| {
        if width > i16::MAX as usize {
            Err(pg_error("54011", "too many columns in JOIN result".into()))
        } else {
            Ok(())
        }
    };
    check_width(projection.len())?;
    if !projection
        .iter()
        .any(|item| matches!(item, JoinItem::Wildcard(_)))
    {
        return Ok(());
    }
    for item in std::mem::take(projection) {
        let JoinItem::Wildcard(slot) = item else {
            check_width(projection.len() + 1)?;
            projection.push(item);
            continue;
        };
        for (table, schema) in schemas.iter().enumerate() {
            if slot.is_some_and(|selected| selected != table) {
                continue;
            }
            for field in schema.fields.iter().filter(|field| field.kind.is_scalar()) {
                // The expansion names what the stored definition names, which
                // becomes the request the table is read with.
                graphql_name(&field.name).map_err(translation_error)?;
                check_width(projection.len() + 1)?;
                projection.push(JoinItem::Column {
                    source: JoinColumn {
                        table: Some(JoinTable::Qualifier(table)),
                        field: field.name.clone(),
                    },
                    alias: field.name.clone(),
                });
            }
        }
    }
    Ok(())
}

impl<'plan> BoundJoin<'plan> {
    pub fn bind(
        plan: &'plan mut JoinPlan,
        schemas: &[Arc<CollectionVersion>],
    ) -> PgWireResult<Self> {
        // Both Describe and Execute validate WHERE before any ON key, even
        // for an empty page and even when a later fetch can be skipped.
        let filters = predicate::filters(plan, plan.predicate.as_deref(), schemas)?;
        let mut on = Vec::with_capacity(plan.joins.len());
        for idx in 0..plan.joins.len() {
            let clause = &plan.joins[idx];
            // Each ON sees only the relations introduced up to that point.
            let joined = idx + 1;
            let visible = &schemas[..=joined];
            let left = Column::resolve(
                visible,
                plan,
                clause.left.table.as_ref(),
                &clause.left.field,
            )?;
            let right = Column::resolve(
                visible,
                plan,
                clause.right.table.as_ref(),
                &clause.right.field,
            )?;
            if (left.table == joined) == (right.table == joined) {
                return Err(pg_error(
                    "42601",
                    "unsupported SQL: JOIN ON requires equality between keys of the new and a prior input"
                        .into(),
                ));
            }
            // Report incompatible operators in SQL order before normalizing
            // the fetch direction.
            OnTypes::check(&left, &right)?;
            let (left_slot, right_slot) = (left.table, right.table);
            let mut types = OnTypes {
                left: left.ty,
                right: right.ty,
            };
            let clause = &mut plan.joins[idx];
            // A pushed WHERE on this side has been checked to reject unmatched rows.
            if clause.join_type == JoinType::Left && !filters[joined].is_empty() {
                clause.join_type = JoinType::Inner;
            }
            clause
                .left
                .table
                .get_or_insert(JoinTable::Qualifier(left_slot));
            clause
                .right
                .table
                .get_or_insert(JoinTable::Qualifier(right_slot));
            if clause.left.slot() == joined {
                std::mem::swap(&mut clause.left, &mut clause.right);
                std::mem::swap(&mut types.left, &mut types.right);
            }
            on.push(types);
        }

        expand_wildcards(&mut plan.projection, schemas)?;
        let blobs = schemas
            .iter()
            .map(|col| crate::blob::blob_fields(col))
            .collect();
        let projection = if plan.grouped() {
            Projection::Grouped(GroupedJoin::bind(plan, schemas)?)
        } else {
            let mut fields = Vec::with_capacity(plan.projection.len());
            for item in &mut plan.projection {
                let JoinItem::Column { source, alias } = item else {
                    unreachable!("aggregate projections are grouped")
                };
                let table = source.table.as_ref();
                let column = Column::find(schemas, table, &source.field)?.ok_or_else(|| {
                    missing_column(&plan.tables, &plan.qualifiers, table, &source.field)
                })?;
                let Column { table, ty, .. } = column;
                source.table.get_or_insert(JoinTable::Qualifier(table));
                fields.push(FieldInfo::new(
                    alias.clone(),
                    None,
                    None,
                    ty,
                    FieldFormat::Text,
                ));
            }
            Projection::Rows(fields)
        };
        Ok(Self {
            plan,
            on,
            projection,
            filters,
            blobs,
        })
    }
}

fn missing_column(
    tables: &[String],
    qualifiers: &[String],
    table: Option<&JoinTable>,
    field: &str,
) -> pgwire::error::PgWireError {
    let name = match table {
        Some(JoinTable::Qualifier(slot)) => &qualifiers[*slot],
        Some(JoinTable::BaseName(slot)) => &tables[*slot],
        Some(JoinTable::Public(slot) | JoinTable::PublicAlias(slot)) => {
            let name = if matches!(table, Some(JoinTable::PublicAlias(_))) {
                &qualifiers[*slot]
            } else {
                &tables[*slot]
            };
            return pg_error(
                "42703",
                format!("column \"public.{name}.{field}\" does not exist"),
            );
        }
        Some(JoinTable::Missing(_) | JoinTable::Ambiguous(_)) => unreachable!("invalid qualifier"),
        None => return pg_error("42703", format!("column \"{field}\" does not exist")),
    };
    pg_error("42703", format!("column \"{name}.{field}\" does not exist"))
}

#[derive(PartialEq)]
pub(super) struct Column<'plan> {
    pub table: usize,
    pub kind: Option<ScalarKind>,
    pub field: &'plan str,
    pub ty: Type,
}

impl<'plan> Column<'plan> {
    pub fn resolve(
        schemas: &[Arc<CollectionVersion>],
        plan: &JoinPlan,
        table: Option<&JoinTable>,
        field: &'plan str,
    ) -> PgWireResult<Self> {
        Self::find(schemas, table, field)?
            .ok_or_else(|| missing_column(&plan.tables, &plan.qualifiers, table, field))
    }

    fn find(
        schemas: &[Arc<CollectionVersion>],
        table: Option<&JoinTable>,
        field: &'plan str,
    ) -> PgWireResult<Option<Self>> {
        let lookup = |table: usize| {
            let (ty, kind) = if field == "_docID" {
                (Type::TEXT, Some(ScalarKind::DocID))
            } else {
                let kind = &schemas[table].field_by_name(field)?.kind;
                let scalar = match kind {
                    FieldKind::Scalar(kind) => Some(*kind),
                    _ => None,
                };
                (field_kind_to_pg_type(kind), scalar)
            };
            Some(Self {
                table,
                field,
                ty,
                kind,
            })
        };
        match table {
            Some(JoinTable::Missing(name)) => {
                return Err(translation_error(PgCompatError::MissingFromEntry(
                    name.clone(),
                )))
            }
            Some(JoinTable::Ambiguous(name)) => {
                return Err(translation_error(PgCompatError::AmbiguousColumn(
                    name.clone(),
                )))
            }
            Some(table) => return Ok(lookup(table.slot())),
            None => {}
        }
        let mut matches = (0..schemas.len()).filter_map(lookup);
        let source = matches.next();
        if matches.next().is_some() {
            return Err(pg_error(
                "42702",
                format!("column reference \"{field}\" is ambiguous"),
            ));
        }
        Ok(source)
    }

    fn group_key(
        schemas: &[Arc<CollectionVersion>],
        key: &'plan JoinColumn,
        folded: Option<&str>,
        plan: &'plan JoinPlan,
    ) -> PgWireResult<Self> {
        // SQL GROUP BY prefers input names. Only a missing, unqualified
        // name may refer to an output alias; ambiguity is not a miss.
        if let Some(column) = Self::find(schemas, key.table.as_ref(), &key.field)? {
            return Ok(column);
        }
        let missing = || {
            missing_column(
                &plan.tables,
                &plan.qualifiers,
                key.table.as_ref(),
                &key.field,
            )
        };
        if key.table.is_some() {
            return Err(missing());
        }
        let lookup = folded.unwrap_or(&key.field);
        let mut target = None;
        for item in &plan.projection {
            let column = match item {
                JoinItem::Column { source, alias } if alias == lookup => Ok(Self::resolve(
                    schemas,
                    plan,
                    source.table.as_ref(),
                    &source.field,
                )?),
                JoinItem::Aggregate {
                    table,
                    expr,
                    explicit_alias,
                } => {
                    // The wire label (e.g. sum_amount) is not a SQL alias.
                    let name = if *explicit_alias {
                        expr.alias.as_str()
                    } else {
                        match expr.func {
                            AggFunc::Count => "count",
                            AggFunc::Sum => "sum",
                            AggFunc::Avg => "avg",
                            AggFunc::Min => "min",
                            AggFunc::Max => "max",
                        }
                    };
                    if name != lookup {
                        continue;
                    }
                    let input = expr
                        .field
                        .as_deref()
                        .map(|field| Self::resolve(schemas, plan, table.as_ref(), field))
                        .transpose()?;
                    Err((&expr.func, input, expr.distinct))
                }
                _ => continue,
            };
            if target.as_ref().is_some_and(|other| other != &column) {
                return Err(pg_error(
                    "42702",
                    format!("GROUP BY \"{}\" is ambiguous", key.field),
                ));
            }
            target = Some(column);
        }
        target.ok_or_else(missing)?.map_err(|_| {
            pg_error(
                "42803",
                "aggregate functions are not allowed in GROUP BY".into(),
            )
        })
    }

    pub fn read<'row>(&self, row: &[&'row Value]) -> &'row Value {
        row[self.table].get(self.field).unwrap_or(&Value::Null)
    }
}

pub(super) struct Aggregate<'plan> {
    pub func: &'plan AggFunc,
    pub input: Option<Column<'plan>>,
    pub distinct: bool,
}

pub(super) enum Output {
    Key(usize),
    Aggregate(usize),
}

pub(super) struct GroupedJoin<'plan> {
    pub keys: Vec<Column<'plan>>,
    pub aggregates: Vec<Aggregate<'plan>>,
    pub output: Vec<Output>,
    pub fields: Vec<FieldInfo>,
}

impl<'plan> GroupedJoin<'plan> {
    pub fn bind(plan: &'plan JoinPlan, schemas: &[Arc<CollectionVersion>]) -> PgWireResult<Self> {
        let keys = plan
            .group_columns
            .iter()
            .map(|(key, folded)| Column::group_key(schemas, key, folded.as_deref(), plan))
            .collect::<PgWireResult<Vec<_>>>()?;
        // A key that is a label may still bind an input of that name, which
        // then becomes the request: the input is a name, whatever the label is.
        for key in &keys {
            graphql_name(key.field).map_err(translation_error)?;
        }
        let mut aggregates = Vec::new();
        let mut fields = Vec::with_capacity(plan.projection.len());
        let mut output = Vec::with_capacity(plan.projection.len());
        for item in &plan.projection {
            let (alias, ty) = match item {
                JoinItem::Wildcard(_) => unreachable!("wildcards expanded before binding"),
                JoinItem::Column { source, alias } => {
                    let column =
                        Column::resolve(schemas, plan, source.table.as_ref(), &source.field)?;
                    let idx = keys.iter().position(|key| key == &column).ok_or_else(|| {
                        pg_error("42803", format!("column \"{}\" must appear in the GROUP BY clause or be used in an aggregate function", source.field))
                    })?;
                    output.push(Output::Key(idx));
                    (alias, column.ty)
                }
                JoinItem::Aggregate { table, expr, .. } => {
                    let input = expr
                        .field
                        .as_deref()
                        .map(|field| Column::resolve(schemas, plan, table.as_ref(), field))
                        .transpose()?;
                    let ty = input.as_ref().map_or(Type::INT8, |col| col.ty.clone());
                    let result = match expr.func {
                        AggFunc::Count => Type::INT8,
                        AggFunc::Sum | AggFunc::Avg
                            if !matches!(ty, Type::INT8 | Type::FLOAT4 | Type::FLOAT8) =>
                        {
                            return Err(pg_error(
                                "42883",
                                format!("{} requires a numeric column", expr.alias),
                            ));
                        }
                        AggFunc::Sum if ty == Type::INT8 => Type::INT8,
                        AggFunc::Sum | AggFunc::Avg => Type::FLOAT8,
                        AggFunc::Min | AggFunc::Max
                            if matches!(
                                ty,
                                Type::INT8
                                    | Type::FLOAT4
                                    | Type::FLOAT8
                                    | Type::TEXT
                                    | Type::TIMESTAMPTZ
                            ) =>
                        {
                            ty
                        }
                        AggFunc::Min | AggFunc::Max => {
                            return Err(pg_error(
                                "42883",
                                format!("{} requires an orderable column", expr.alias),
                            ))
                        }
                    };
                    output.push(Output::Aggregate(aggregates.len()));
                    aggregates.push(Aggregate {
                        func: &expr.func,
                        input,
                        distinct: expr.distinct
                            && !matches!(expr.func, AggFunc::Min | AggFunc::Max),
                    });
                    (&expr.alias, result)
                }
            };
            fields.push(FieldInfo::new(
                alias.clone(),
                None,
                None,
                ty,
                FieldFormat::Text,
            ));
        }
        Ok(Self {
            keys,
            aggregates,
            output,
            fields,
        })
    }

    pub fn inputs(&self, table: usize) -> impl Iterator<Item = &'plan str> + '_ {
        self.keys
            .iter()
            .chain(self.aggregates.iter().filter_map(|agg| agg.input.as_ref()))
            .filter(move |col| col.table == table)
            .map(|col| col.field)
    }
}
