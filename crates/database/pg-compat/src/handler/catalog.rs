use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::error::{PgWireError, PgWireResult};

use crate::bridge::{CatalogQuery, Cell};
use crate::encode;
use crate::metadata::ForeignKeyInfo;

use super::DefraQueryHandler;

impl DefraQueryHandler {
    /// Execute the plan the caller already lowered, so the statement is
    /// classified once and the answer cannot come from a reparse.
    ///
    /// `staged` is what the session's open transaction has registered, which
    /// no other session sees.
    pub(super) async fn handle_catalog_plan(
        &self,
        plan: crate::bridge::CatalogPlan,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
        staged: &[ForeignKeyInfo],
    ) -> PgWireResult<Response> {
        let rows = match plan.kind {
            // The scalar has one row; the plan's own schema and window decide
            // what the answer is.
            CatalogQuery::CurrentSchema => vec![vec![(
                "current_schema".to_string(),
                Cell::Text("public".to_string()),
            )]],
            CatalogQuery::InfoSchemaTables => self.info_schema_table_rows(txn_id, caller).await?,
            CatalogQuery::InfoSchemaColumns => self.info_schema_column_rows(txn_id, caller).await?,
            CatalogQuery::PgIndexes => self.pg_index_rows(txn_id, caller).await?,
            CatalogQuery::Relations => self.relation_rows(txn_id, caller).await?,
            CatalogQuery::Namespaces => vec![vec![(
                "pg_namespace.nspname".into(),
                Cell::Text("public".into()),
            )]],
            CatalogQuery::EmptyRegistry => Vec::new(),
            CatalogQuery::ForeignKeys => self.ddl_view(staged, |meta| fk_rows(&meta.foreign_keys)),
            CatalogQuery::PkColumns => self.pk_column_rows(plan.table(), txn_id, caller).await?,
            CatalogQuery::PgTypes => encode::pg_type_rows(),
            CatalogQuery::PgTypeArrayTypes => encode::pg_type_array_rows(),
        };
        encode::encode_planned_rows(&plan, rows)
    }

    async fn relation_rows(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Vec<(String, Cell)>>> {
        let collections = self.collections_for(txn_id, caller)?;
        let names = collections
            .list_collections()
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?;
        let mut rows = Vec::with_capacity(names.len());
        for name in names {
            let Some(version) = collections
                .get_collection(&name)
                .await
                .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            else {
                continue;
            };
            let (kind, label) = if version.query.is_none() && version.downsample_source.is_none() {
                ("r", "table")
            } else if version.is_materialized {
                ("m", "materialized_view")
            } else {
                ("v", "view")
            };
            rows.push(vec![
                ("pg_namespace.nspname".into(), Cell::Text("public".into())),
                ("pg_class.relname".into(), Cell::Text(name)),
                ("pg_class.relkind".into(), Cell::Text(kind.into())),
                ("pg_class.kind_label".into(), Cell::Text(label.into())),
                ("pg_class.relrowsecurity".into(), Cell::Bool(false)),
            ]);
        }
        Ok(rows)
    }

    async fn info_schema_table_rows(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Vec<(String, Cell)>>> {
        let names = self
            .collections_for(txn_id, caller)?
            .list_collections()
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?;
        Ok(names
            .into_iter()
            .map(|name| {
                vec![
                    (
                        "tables.table_schema".to_string(),
                        Cell::Text("public".to_string()),
                    ),
                    ("tables.table_name".to_string(), Cell::Text(name)),
                    (
                        "tables.table_type".to_string(),
                        Cell::Text("BASE TABLE".to_string()),
                    ),
                ]
            })
            .collect())
    }

    async fn info_schema_column_rows(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Vec<(String, Cell)>>> {
        let collections = self.collections_for(txn_id, caller)?;
        let names = collections
            .list_collections()
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?;
        let mut rows = Vec::new();
        for name in &names {
            if let Ok(Some(col)) = collections.get_collection(name).await {
                for (pos, field) in col.fields.iter().enumerate() {
                    if !field.kind.is_scalar() {
                        continue;
                    }
                    rows.push(vec![
                        (
                            "columns.table_schema".to_string(),
                            Cell::Text("public".to_string()),
                        ),
                        ("columns.table_name".to_string(), Cell::Text(name.clone())),
                        (
                            "columns.column_name".to_string(),
                            Cell::Text(field.name.clone()),
                        ),
                        (
                            "columns.ordinal_position".to_string(),
                            Cell::Int((pos + 1) as i64),
                        ),
                        (
                            "columns.data_type".to_string(),
                            Cell::Text(encode::field_kind_to_pg_type_name(&field.kind)),
                        ),
                        (
                            "columns.is_nullable".to_string(),
                            Cell::Text(
                                match field.kind.is_nillable() {
                                    true => "YES",
                                    false => "NO",
                                }
                                .to_string(),
                            ),
                        ),
                    ]);
                }
            }
        }
        Ok(rows)
    }

    /// Every table's indexes, as the collection definitions hold them: the
    /// keys of a table are indexes of it, so they are listed here and a key
    /// that was dropped is not, nor an index whose build failed.
    async fn pg_index_rows(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Vec<(String, Cell)>>> {
        let mut rows = Vec::new();
        for table in self
            .catalog_relations(txn_id, caller)
            .await?
            .iter()
            .filter(|relation| relation.is_table())
        {
            for index in table.built_indexes() {
                rows.push(vec![
                    (
                        "pg_indexes.schemaname".to_string(),
                        Cell::Text("public".to_string()),
                    ),
                    (
                        "pg_indexes.tablename".to_string(),
                        Cell::Text(table.version.name.clone()),
                    ),
                    (
                        "pg_indexes.indexname".to_string(),
                        Cell::Text(index.name.clone()),
                    ),
                ]);
            }
        }
        Ok(rows)
    }

    /// The columns of `table`'s primary key: those of its unique index named
    /// `<table>_pkey`, in the order the key lists them.
    async fn pk_column_rows(
        &self,
        table: Option<&str>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<Vec<(String, Cell)>>> {
        let Some(table_name) = table else {
            return Ok(Vec::new());
        };
        let relations = self.catalog_relations(txn_id, caller).await?;
        Ok(relations
            .iter()
            .find(|relation| relation.version.name == table_name && relation.is_table())
            .map(|table| pk_rows(&table.version.name, table.built_indexes()))
            .unwrap_or_default())
    }
}

/// The joined FK discovery rows: the equijoin is on the constraint name alone,
/// so each source row pairs with every usage row of the same name — one row per
/// `(constraint, table)` on each side, not one per metadata record.
pub(crate) fn fk_rows(foreign_keys: &[ForeignKeyInfo]) -> Vec<Vec<(String, Cell)>> {
    let mut rows = Vec::with_capacity(foreign_keys.len());
    for from in foreign_keys {
        for to in foreign_keys
            .iter()
            .filter(|other| other.constraint_name == from.constraint_name)
        {
            rows.push(vec![
                (
                    "table_constraints.table_name".to_string(),
                    Cell::Text(from.from_table.clone()),
                ),
                (
                    "table_constraints.constraint_name".to_string(),
                    Cell::Text(from.constraint_name.clone()),
                ),
                (
                    "constraint_column_usage.table_name".to_string(),
                    Cell::Text(to.to_table.clone()),
                ),
                (
                    "constraint_column_usage.constraint_name".to_string(),
                    Cell::Text(to.constraint_name.clone()),
                ),
                (
                    "table_constraints.table_schema".to_string(),
                    Cell::Text("public".to_string()),
                ),
                (
                    "constraint_column_usage.table_schema".to_string(),
                    Cell::Text("public".to_string()),
                ),
                (
                    "table_constraints.constraint_type".to_string(),
                    Cell::Text("FOREIGN KEY".to_string()),
                ),
            ]);
        }
    }
    rows
}

/// The primary-key rows: one per column of the table's key, carrying the
/// `indisprimary` predicate the probe filters on. The key is the unique index
/// named `<table>_pkey`; an index of that name that is not unique is no key.
pub(crate) fn pk_rows<'a>(
    table: &str,
    indexes: impl IntoIterator<Item = &'a schema::IndexDescription>,
) -> Vec<Vec<(String, Cell)>> {
    let key = format!("{table}_pkey");
    indexes
        .into_iter()
        .find(|index| index.name == key && index.unique)
        .map(|index| {
            index
                .fields
                .iter()
                .map(|field| {
                    vec![
                        (
                            "pg_attribute.attname".to_string(),
                            Cell::Text(field.name.clone()),
                        ),
                        ("pg_index.indisprimary".to_string(), Cell::Bool(true)),
                    ]
                })
                .collect()
        })
        .unwrap_or_default()
}
