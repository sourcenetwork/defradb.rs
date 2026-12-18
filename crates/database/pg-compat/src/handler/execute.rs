//! SQL execution dispatch for the Postgres wire protocol handler.

use futures::Sink;
use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::api::ClientInfo;
use pgwire::error::PgWireResult;
use pgwire::messages::PgWireBackendMessage;
use rapidhash::HashMapExt;
use tracing::{debug, warn};

use crate::bridge::{
    extract_table_from_sql, is_system_catalog_query, sql_to_graphql_typed, MutationKind,
    SqlStatement,
};
use crate::encode;
use crate::metadata::{IndexInfo, PrimaryKeyInfo};

use super::{auth, cascade, pg_error, DefraQueryHandler, TXN_ID_KEY};

impl DefraQueryHandler {
    /// Translate SQL, execute, and return a single Response.
    pub(crate) async fn execute_sql<C>(&self, client: &mut C, sql: &str) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        if let Err(expired) = auth::ensure_session_live(client) {
            // The FATAL error ends the session: its open transaction goes too.
            self.abandon_open_txn(client);
            return Err(expired);
        }
        if is_system_catalog_query(sql) {
            debug!(sql, "Handling system catalog query");
            return self.handle_system_catalog(sql).await;
        }

        let field_types = self.build_field_type_map(sql).await;
        let statement = match sql_to_graphql_typed(sql, field_types.as_ref()) {
            Ok(stmt) => stmt,
            Err(e) => {
                warn!(error = %e, sql, "SQL translation failed");
                return Err(pg_error("42601", e.to_string()));
            }
        };

        let txn_id = client.metadata().get(TXN_ID_KEY).cloned();
        let caller = auth::session_caller(client);

        match statement {
            SqlStatement::Query(graphql) => {
                self.handle_query_single(&graphql, txn_id.as_deref(), caller.as_ref())
                    .await
            }
            SqlStatement::Mutation {
                graphql,
                table_name,
                mutation_name,
                kind:
                    MutationKind::Delete {
                        selector,
                        returning,
                    },
            } => {
                // Keep the same foreign keys from dispatch through discovery.
                // Do not hold an Atom guard across database awaits.
                let references = self.ddl_metadata.peek(|meta| {
                    let edges = meta.foreign_keys.iter().filter(|fk| fk.on_delete_cascade);
                    edges
                        .clone()
                        .any(|fk| fk.to_table == table_name)
                        .then(|| edges.cloned().collect())
                });
                let Some(references) = references else {
                    return self
                        .handle_mutation_single(
                            &graphql,
                            &table_name,
                            &mutation_name,
                            MutationKind::Delete {
                                selector,
                                returning,
                            },
                            txn_id.as_deref(),
                            caller.as_ref(),
                        )
                        .await;
                };
                self.handle_delete_with_cascade(
                    &graphql,
                    cascade::RootDelete {
                        table_name,
                        references,
                        mutation_name,
                        selector,
                        returning,
                    },
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::Mutation {
                graphql,
                table_name,
                mutation_name,
                kind,
            } => {
                self.handle_mutation_single(
                    &graphql,
                    &table_name,
                    &mutation_name,
                    kind,
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::Upsert {
                graphql,
                table_name,
                return_fields,
                rows,
            } => {
                self.handle_upsert(
                    &graphql,
                    &table_name,
                    &return_fields,
                    rows,
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::SyntheticQuery { columns } => encode::encode_synthetic_response(&columns),
            SqlStatement::Begin => self.handle_begin_single(client).await,
            SqlStatement::Commit => self.handle_commit_single(client).await,
            SqlStatement::Rollback => self.handle_discard_single(client).await,
            SqlStatement::CreateTable {
                sdl,
                table_name,
                primary_key_columns,
                inline_foreign_keys,
            } => {
                self.ddl_metadata.rcu(|current| {
                    let mut next = current.clone();
                    if !primary_key_columns.is_empty() {
                        next.add_primary_key(PrimaryKeyInfo {
                            table_name: table_name.clone(),
                            columns: primary_key_columns.clone(),
                        });
                    }
                    for fk in &inline_foreign_keys {
                        next.add_foreign_key(&table_name, fk);
                    }
                    next
                });
                self.handle_create_table(&sdl).await
            }
            SqlStatement::CreateIndex {
                index_name,
                table_name,
                columns,
            } => {
                if let Some(name) = &index_name {
                    self.ddl_metadata.rcu(|current| {
                        let mut next = current.clone();
                        next.add_index(IndexInfo {
                            index_name: name.clone(),
                            table_name: table_name.clone(),
                            columns: columns.clone(),
                        });
                        next
                    });
                }
                debug!(sql, "DDL CREATE INDEX accepted");
                Ok(encode::encode_empty_response("CREATE INDEX"))
            }
            SqlStatement::AlterTable {
                table_name,
                foreign_keys,
            } => {
                self.ddl_metadata.rcu(|current| {
                    let mut next = current.clone();
                    for fk in &foreign_keys {
                        next.add_foreign_key(&table_name, fk);
                    }
                    next
                });
                debug!(sql, "DDL ALTER TABLE accepted");
                Ok(encode::encode_empty_response("ALTER TABLE"))
            }
            SqlStatement::DropTable => {
                debug!(sql, "DDL DROP TABLE accepted");
                Ok(encode::encode_empty_response("DROP TABLE"))
            }
            SqlStatement::Aggregate {
                table_name,
                aggregates,
                filter,
            } => {
                self.handle_aggregate(
                    &table_name,
                    &aggregates,
                    filter.as_deref(),
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::GroupBy {
                table_name,
                group_columns,
                aggregates,
                non_agg_columns,
                filter,
                having_filter,
            } => {
                self.handle_group_by(
                    &table_name,
                    &group_columns,
                    &aggregates,
                    &non_agg_columns,
                    filter.as_deref(),
                    having_filter.as_ref(),
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::Join {
                selection,
                filter,
                order,
                limit,
                offset,
            } => {
                self.handle_join(
                    &selection,
                    filter.as_deref(),
                    order.as_deref(),
                    limit.as_deref(),
                    offset.as_deref(),
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::Distinct { inner } => {
                self.handle_distinct(*inner, client, txn_id, caller).await
            }
            SqlStatement::SetOperation {
                left_query,
                right_query,
                op,
            } => {
                self.handle_set_operation(
                    &left_query,
                    &right_query,
                    &op,
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
            SqlStatement::Subquery {
                outer_table,
                outer_filter,
                outer_fields,
                inner_table,
                inner_column,
                join_column,
                negated,
            } => {
                self.handle_subquery(
                    &outer_table,
                    outer_filter.as_deref(),
                    &outer_fields,
                    &inner_table,
                    &inner_column,
                    &join_column,
                    negated,
                    txn_id.as_deref(),
                    caller.as_ref(),
                )
                .await
            }
        }
    }

    pub(crate) async fn build_field_type_map(
        &self,
        sql: &str,
    ) -> Option<crate::bridge::FieldTypeMap> {
        use schema::FieldKind;

        let table_name = extract_table_from_sql(sql)?;
        let collection = self.collections.get_collection(&table_name).await.ok()??;
        let mut types = crate::bridge::FieldTypeMap::new();
        for field in &collection.fields {
            if let FieldKind::Scalar(scalar) = &field.kind {
                types.insert(field.name.clone(), *scalar);
            }
        }
        Some(types)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn handle_upsert(
        &self,
        graphql: &str,
        table_name: &str,
        return_fields: &str,
        rows: usize,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        debug!(graphql, rows, "Upsert: running all VALUES rows");

        let response = self.execute_graphql(graphql, txn_id, caller).await?;
        if response.has_errors() {
            return Err(pg_error("XX000", super::format_errors(&response.errors)));
        }

        let mut docs = Vec::new();
        if let Some(data) = &response.data {
            for row in 0..rows {
                if let Some(serde_json::Value::Array(returned)) = data.get(format!("row_{row}")) {
                    docs.extend(returned.iter().cloned());
                }
            }
        }
        let changed = docs.len();

        if return_fields != "_docID" {
            if let Ok(Some(collection)) = self.collections.get_collection(table_name).await {
                let requested = encode::extract_requested_fields(return_fields);
                return encode::encode_response(&docs, &collection, &requested);
            }
        }

        Ok(super::execution_tag(&MutationKind::Insert, changed))
    }

    pub(crate) async fn handle_create_table(&self, sdl: &str) -> PgWireResult<Response> {
        let mgr = self.schema_manager.as_ref().ok_or_else(|| {
            pg_error(
                "0A000",
                "CREATE TABLE not supported: no schema manager configured".to_string(),
            )
        })?;

        debug!(sdl, "Creating collection from DDL");
        mgr.add_collection(sdl)
            .await
            .map_err(|e| pg_error("42000", e.to_string()))?;

        Ok(encode::encode_empty_response("CREATE TABLE"))
    }
}
