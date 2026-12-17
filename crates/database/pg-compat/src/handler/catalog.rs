use std::cmp::Ordering;

use pgwire::api::results::{FieldFormat, FieldInfo, Response};
use pgwire::api::Type;
use pgwire::error::{PgWireError, PgWireResult};

use crate::bridge::catalog::{
    catalog_query, CatalogField, CatalogFilter, CatalogOperator, CatalogOrder, CatalogPredicate,
    CatalogQuery, CatalogShape, CatalogValue,
};
use crate::encode;

use super::{extract_regclass_table, pg_error, DefraQueryHandler};

impl DefraQueryHandler {
    pub(super) fn describe_system_catalog(&self, sql: &str) -> PgWireResult<Vec<FieldInfo>> {
        let query = parse_catalog(sql)?;
        Ok(query
            .columns
            .iter()
            .map(|column| text_field(&column.name))
            .collect())
    }

    pub(super) async fn handle_system_catalog(&self, sql: &str) -> PgWireResult<Response> {
        let query = parse_catalog(sql)?;
        if query.unresolved_params {
            return Err(pg_error(
                "42601",
                "catalog query parameters were not substituted".into(),
            ));
        }
        if matches!(query.shape, CatalogShape::CurrentSchema) {
            return encode::encode_single_value_response(&query.columns[0].name, "public");
        }
        let mut rows = self.catalog_rows(&query, sql).await?;
        if let Some(filter) = &query.filter {
            rows.retain(|row| matches_filter(filter, row));
        }
        sort_rows(&mut rows, &query.order);
        let skip = query.offset;
        let take = query.limit.unwrap_or(usize::MAX);
        let projected = rows
            .into_iter()
            .skip(skip)
            .take(take)
            .map(|row| {
                query
                    .columns
                    .iter()
                    .map(|column| row[column.field].clone())
                    .collect()
            })
            .collect::<Vec<Vec<Option<String>>>>();
        let names = query
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect::<Vec<_>>();
        encode::encode_text_projection(&names, &projected)
    }

    async fn catalog_rows(
        &self,
        query: &CatalogQuery,
        sql: &str,
    ) -> PgWireResult<Vec<Vec<Option<String>>>> {
        match &query.shape {
            CatalogShape::CurrentSchema => Ok(Vec::new()),
            CatalogShape::InformationSchemaTables { .. } => {
                let names = self
                    .collections
                    .list_collections()
                    .await
                    .map_err(|error| PgWireError::ApiError(Box::new(error)))?;
                Ok(names
                    .into_iter()
                    .map(|name| {
                        field_row(&query.fields, |field| match field.column.as_str() {
                            "table_schema" => Some("public".into()),
                            "table_name" => Some(name.clone()),
                            "table_type" => Some("BASE TABLE".into()),
                            _ => None,
                        })
                    })
                    .collect())
            }
            CatalogShape::InformationSchemaColumns { .. } => {
                let names = self
                    .collections
                    .list_collections()
                    .await
                    .map_err(|error| PgWireError::ApiError(Box::new(error)))?;
                let mut rows = Vec::new();
                for name in names {
                    if let Ok(Some(collection)) = self.collections.get_collection(&name).await {
                        for (position, field) in collection.fields.iter().enumerate() {
                            if !field.kind.is_scalar() {
                                continue;
                            }
                            rows.push(field_row(&query.fields, |column| {
                                Some(match column.column.as_str() {
                                    "table_schema" => "public".into(),
                                    "table_name" => name.clone(),
                                    "column_name" => field.name.clone(),
                                    "ordinal_position" => (position + 1).to_string(),
                                    "data_type" => encode::field_kind_to_pg_type_name(&field.kind),
                                    "is_nullable" => "YES".into(),
                                    _ => return None,
                                })
                            }));
                        }
                    }
                }
                Ok(rows)
            }
            CatalogShape::PgIndexes { .. } => {
                let metadata = self.ddl_metadata.peek(|metadata| metadata.clone());
                Ok(metadata
                    .indexes
                    .into_iter()
                    .map(|index| {
                        field_row(&query.fields, |field| match field.column.as_str() {
                            "schemaname" => Some("public".into()),
                            "tablename" => Some(index.table_name.clone()),
                            "indexname" => Some(index.index_name.clone()),
                            _ => None,
                        })
                    })
                    .collect())
            }
            CatalogShape::PgTypes { .. } => Ok(encode::PG_TYPES
                .iter()
                .map(|&(oid, name)| {
                    field_row(&query.fields, |field| match field.column.as_str() {
                        "oid" => Some(oid.into()),
                        "typname" => Some(name.into()),
                        _ => None,
                    })
                })
                .collect()),
            CatalogShape::ForeignKeys { constraints, usage } => {
                let metadata = self.ddl_metadata.peek(|metadata| metadata.clone());
                Ok(metadata
                    .foreign_keys
                    .into_iter()
                    .map(|foreign_key| {
                        field_row(&query.fields, |field| {
                            if field.source == *constraints {
                                match field.column.as_str() {
                                    "table_name" => Some(foreign_key.from_table.clone()),
                                    "constraint_name" => Some(foreign_key.constraint_name.clone()),
                                    "constraint_type" => Some("FOREIGN KEY".into()),
                                    "table_schema" => Some("public".into()),
                                    _ => None,
                                }
                            } else if field.source == *usage {
                                match field.column.as_str() {
                                    "table_name" => Some(foreign_key.to_table.clone()),
                                    "constraint_name" => Some(foreign_key.constraint_name.clone()),
                                    "table_schema" => Some("public".into()),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        })
                    })
                    .collect())
            }
            CatalogShape::PrimaryKeys { .. } => {
                let metadata = self.ddl_metadata.peek(|metadata| metadata.clone());
                let table = extract_regclass_table(sql).unwrap_or_default();
                let Some(primary_key) = metadata.primary_key_for(&table) else {
                    return Ok(Vec::new());
                };
                Ok(primary_key
                    .columns
                    .iter()
                    .map(|column| {
                        field_row(&query.fields, |field| {
                            (field.column == "attname").then(|| column.clone())
                        })
                    })
                    .collect())
            }
        }
    }
}

fn parse_catalog(sql: &str) -> PgWireResult<CatalogQuery> {
    catalog_query(sql)
        .map_err(|error| pg_error("0A000", error.to_string()))?
        .ok_or_else(|| pg_error("XX000", "statement is not a catalog query".into()))
}

fn field_row(
    fields: &[CatalogField],
    mut value: impl FnMut(&CatalogField) -> Option<String>,
) -> Vec<Option<String>> {
    fields.iter().map(&mut value).collect()
}

fn text_field(name: &str) -> FieldInfo {
    FieldInfo::new(name.to_string(), None, None, Type::TEXT, FieldFormat::Text)
}

fn matches_filter(filter: &CatalogFilter, row: &[Option<String>]) -> bool {
    match filter {
        CatalogFilter::Predicate(predicate) => matches_predicate(predicate, row),
        CatalogFilter::And(parts) => parts.iter().all(|part| matches_filter(part, row)),
        CatalogFilter::Or(parts) => parts.iter().any(|part| matches_filter(part, row)),
        CatalogFilter::Not(inner) => !matches_filter(inner, row),
    }
}

fn matches_predicate(predicate: &CatalogPredicate, row: &[Option<String>]) -> bool {
    let cell = row[predicate.field].as_deref();
    match predicate.operator {
        CatalogOperator::IsNull => cell.is_none(),
        CatalogOperator::IsNotNull => cell.is_some(),
        CatalogOperator::Eq | CatalogOperator::Ne => match (cell, &predicate.value) {
            (Some(cell), Some(CatalogValue::Text(value))) => {
                (cell == value) == (predicate.operator == CatalogOperator::Eq)
            }
            _ => false,
        },
    }
}

fn sort_rows(rows: &mut [Vec<Option<String>>], order: &[CatalogOrder]) {
    rows.sort_by(|left, right| {
        for clause in order {
            let ordering = compare_nullable(
                left[clause.field].as_deref(),
                right[clause.field].as_deref(),
                clause.ascending,
                clause.nulls_first,
            );
            if ordering != Ordering::Equal {
                return ordering;
            }
        }
        Ordering::Equal
    });
}

fn compare_nullable(
    left: Option<&str>,
    right: Option<&str>,
    ascending: bool,
    nulls_first: bool,
) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => {
            if nulls_first {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (Some(_), None) => {
            if nulls_first {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (Some(left), Some(right)) => {
            if ascending {
                left.cmp(right)
            } else {
                right.cmp(left)
            }
        }
    }
}
