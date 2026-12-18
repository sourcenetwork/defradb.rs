//! SQL execution dispatch for the Postgres wire protocol handler.

use futures::Sink;
use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::api::ClientInfo;
use pgwire::error::PgWireResult;
use pgwire::messages::PgWireBackendMessage;
use rapidhash::HashMapExt;
use tracing::{debug, warn};

use crate::bridge::{self, FieldTypeMap, MutationKind, SqlStatement};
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
        // Classify once, with the values this statement actually has, and
        // dispatch on that answer: a prepared statement's shape is not an
        // executable plan, and catalog SQL this surface cannot execute has no
        // tables behind it, so translating it would report the wrong thing.
        match crate::bridge::catalog_classification(sql) {
            crate::bridge::CatalogStatement::Planned(plan) => {
                debug!(sql, "Handling system catalog query");
                return self.handle_catalog_plan(*plan).await;
            }
            crate::bridge::CatalogStatement::Unsupported => {
                return Err(pg_error(
                    "0A000",
                    "this catalog operation is not supported over the Postgres wire protocol"
                        .into(),
                ))
            }
            crate::bridge::CatalogStatement::Ordinary => {}
        }

        let statement = match self.translate_sql(sql).await {
            Ok(stmt) => stmt,
            Err(e) => {
                warn!(error = %e, sql, "SQL translation failed");
                return Err(e);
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
                insert_graphql,
                update_graphql,
                check_graphql,
                table_name,
                insert_mutation_name,
                update_mutation_name,
            } => {
                self.handle_upsert(
                    &insert_graphql,
                    &update_graphql,
                    &check_graphql,
                    &table_name,
                    &insert_mutation_name,
                    &update_mutation_name,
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

    async fn translate_sql(&self, sql: &str) -> PgWireResult<SqlStatement> {
        use sqlparser::ast::{SetExpr, Statement};

        let syntax = |e: crate::error::PgCompatError| pg_error("42601", e.to_string());
        let statement = bridge::parse_statement(sql).map_err(syntax)?;
        if let Statement::Query(query) = &statement {
            let mut body = query.body.as_ref();
            while let SetExpr::Query(inner) = body {
                body = inner.body.as_ref();
            }
            match body {
                SetExpr::Select(select) => {
                    let Some(predicate) = &select.selection else {
                        return bridge::translate_statement(&statement, None, &[]).map_err(syntax);
                    };
                    if bridge::join::has_joins(select) {
                        return self.translate_filtered_join(select, query, predicate).await;
                    }
                }
                // Set operation arms load their own schemas when translated.
                _ => return bridge::translate_statement(&statement, None, &[]).map_err(syntax),
            }
        }
        let primary = match bridge::statement_table(&statement) {
            Some(name) => self.field_types_for(&name).await,
            None => None,
        };
        bridge::translate_statement(&statement, primary.as_ref(), &[]).map_err(syntax)
    }

    pub(super) async fn field_types_for(&self, table: &str) -> Option<FieldTypeMap> {
        use schema::FieldKind;

        let collection = self.collections.get_collection(table).await.ok()??;
        let mut types = FieldTypeMap::with_capacity(collection.fields.len());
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
        insert_graphql: &str,
        update_graphql: &str,
        check_graphql: &str,
        table_name: &str,
        insert_mutation_name: &str,
        update_mutation_name: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        debug!(check_graphql, "Upsert: checking for existing row");

        let check_response = self.execute_graphql(check_graphql, txn_id, caller).await?;
        let exists = check_response
            .data
            .as_ref()
            .and_then(|d| {
                let table = super::extract_table_name_from_graphql(check_graphql);
                d.get(&table)
            })
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty());

        if exists {
            debug!(update_graphql, "Upsert: row exists, updating");
            self.handle_mutation_single(
                update_graphql,
                table_name,
                update_mutation_name,
                MutationKind::Update,
                txn_id,
                caller,
            )
            .await
        } else {
            debug!(insert_graphql, "Upsert: no existing row, inserting");
            self.handle_mutation_single(
                insert_graphql,
                table_name,
                insert_mutation_name,
                MutationKind::Insert,
                txn_id,
                caller,
            )
            .await
        }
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
