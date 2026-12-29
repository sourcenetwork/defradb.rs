//! SQL execution dispatch for the Postgres wire protocol handler.

use std::sync::Arc;

use futures::Sink;
use identity::auth::Caller;
use pgwire::api::results::Response;
use pgwire::api::ClientInfo;
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::response::TransactionStatus;
use pgwire::messages::PgWireBackendMessage;
use rapidhash::HashMapExt;
use tracing::{debug, warn};

use crate::bridge::{self, FieldTypeMap, MutationKind, SqlStatement, UpsertRow};
use crate::encode;
use crate::metadata::{IndexInfo, PrimaryKeyInfo};

use super::auth;
use super::{cascade, format_errors, pg_error, DefraQueryHandler, Mutation, TXN_ID_KEY};

/// What the rows of one `INSERT ... ON CONFLICT` produced.
struct UpsertOutcome {
    /// The documents the mutations returned, in row order.
    docs: Vec<serde_json::Value>,
    row_count: usize,
}

fn set_assignments(statement: &sqlparser::ast::Statement) -> Option<&[sqlparser::ast::Assignment]> {
    use sqlparser::ast::{OnConflictAction, OnInsert, Statement};
    match statement {
        Statement::Update { assignments, .. } => Some(assignments),
        Statement::Insert(insert) => {
            let OnInsert::OnConflict(conflict) = insert.on.as_ref()? else {
                return None;
            };
            match &conflict.action {
                OnConflictAction::DoUpdate(update) => Some(&update.assignments),
                OnConflictAction::DoNothing => None,
            }
        }
        _ => None,
    }
}

fn upsert_error(errors: &[query::QueryResponseError]) -> PgWireError {
    use query::executor::{
        PERMISSION_DENIED_ERROR_CODE, TXN_CONFLICT_ERROR_CODE, TXN_RETRY_EXHAUSTED_ERROR_CODE,
    };

    let first = errors.first();
    let code = match first.and_then(query::QueryResponseError::code) {
        Some(PERMISSION_DENIED_ERROR_CODE) => "42501",
        Some(TXN_CONFLICT_ERROR_CODE | TXN_RETRY_EXHAUSTED_ERROR_CODE) => "40001",
        None if first.is_some_and(query::QueryResponseError::is_access_refused) => "42501",
        _ => "XX000",
    };
    pg_error(code, format_errors(errors))
}

impl DefraQueryHandler {
    pub(crate) fn aborted_transaction() -> PgWireError {
        pg_error(
            "25P02",
            "current transaction is aborted, commands ignored until end of transaction block"
                .into(),
        )
    }

    /// Translate SQL, execute, and return a single Response.
    pub(crate) async fn execute_sql<C>(&self, client: &mut C, sql: &str) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        self.check_session(client)?;
        if client.transaction_status() == TransactionStatus::Error {
            return match bridge::parse_statement(sql) {
                Ok(None) => Ok(Response::EmptyQuery),
                Ok(Some(
                    sqlparser::ast::Statement::Commit { .. }
                    | sqlparser::ast::Statement::Rollback { .. },
                )) => self.handle_discard_single(client).await,
                _ => Err(Self::aborted_transaction()),
            };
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
                ));
            }
            crate::bridge::CatalogStatement::Ordinary => {}
        }

        let Some(parsed) = bridge::parse_statement(sql).map_err(super::translation_error)? else {
            return Ok(Response::EmptyQuery);
        };
        let txn_id = client.metadata().get(TXN_ID_KEY).cloned();
        let caller = auth::session_caller(client);
        let statement = match self
            .translate_sql(parsed, txn_id.as_deref(), caller.as_ref())
            .await
        {
            Ok(stmt) => stmt,
            Err(e) => {
                warn!(error = %e, sql, "SQL translation failed");
                return Err(e);
            }
        };

        match statement {
            SqlStatement::Query(graphql) => {
                self.handle_query_single(&graphql, txn_id.as_deref(), caller.as_ref())
                    .await
            }
            SqlStatement::Mutation {
                graphql,
                table_name,
                mutation_name,
                kind,
                returning,
            } => {
                // Pin the RETURNING schema before any dispatch, including
                // cascade discovery, so a concurrent DROP cannot erase it.
                let mutation = Mutation {
                    graphql: &graphql,
                    name: &mutation_name,
                    returning: self
                        .returning_collection(&table_name, returning.as_deref())
                        .await?,
                };
                match kind {
                    MutationKind::Delete {
                        selector,
                        returning: delete_returning,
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
                                    mutation,
                                    MutationKind::Delete {
                                        selector,
                                        returning: delete_returning,
                                    },
                                    txn_id.as_deref(),
                                    caller.as_ref(),
                                )
                                .await;
                        };
                        self.handle_delete_with_cascade(
                            mutation,
                            cascade::RootDelete {
                                table_name,
                                references,
                                selector,
                                returning: delete_returning,
                            },
                            txn_id.as_deref(),
                            caller.as_ref(),
                        )
                        .await
                    }
                    kind => {
                        self.handle_mutation_single(
                            mutation,
                            kind,
                            txn_id.as_deref(),
                            caller.as_ref(),
                        )
                        .await
                    }
                }
            }
            SqlStatement::Upsert {
                table_name,
                rows,
                returning,
            } => {
                self.handle_upsert(table_name, rows, returning, txn_id.as_deref(), caller)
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
            SqlStatement::Join(plan) => {
                self.handle_join(plan, txn_id.as_deref(), caller.as_ref())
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

    async fn translate_sql(
        &self,
        statement: sqlparser::ast::Statement,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<SqlStatement> {
        use sqlparser::ast::{SetExpr, Statement};

        if let Statement::Query(query) = &statement {
            let mut body = query.body.as_ref();
            while let SetExpr::Query(inner) = body {
                body = inner.body.as_ref();
            }
            // JOIN binding loads each source in the transaction snapshot.
            // Set operation arms also resolve their own schema.
            if !matches!(body, SetExpr::Select(select) if select.selection.is_some() && !bridge::join::involves_join(body))
            {
                return bridge::translate_statement(&statement, None)
                    .map_err(super::translation_error);
            }
        }
        let primary = match (
            bridge::statement_table(&statement),
            set_assignments(&statement),
        ) {
            (Some(name), Some(assignments)) => Some(
                self.assignment_types(&name, assignments, txn_id, caller)
                    .await?,
            ),
            (Some(name), None) => self.field_types_for(&name).await,
            (None, _) => None,
        };
        bridge::translate_statement(&statement, primary.as_ref()).map_err(super::translation_error)
    }

    // Scalar hints cannot distinguish registers from counters. Check every
    // target against the same schema before even the first upsert row runs.
    async fn assignment_types(
        &self,
        table: &str,
        assignments: &[sqlparser::ast::Assignment],
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<FieldTypeMap> {
        let collection = self
            .session_collections(txn_id, caller)?
            .get_collection(table)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            .ok_or_else(|| pg_error("42P01", format!("relation \"{table}\" does not exist")))?;
        for assignment in assignments {
            let field = bridge::dml::assignment_target_name(&assignment.target)
                .map_err(super::translation_error)?;
            if collection
                .field_by_name(&field)
                .is_some_and(|f| f.crdt_type.is_counter())
            {
                return Err(pg_error(
                    "0A000",
                    format!("cannot assign to counter column \"{field}\""),
                ));
            }
        }
        Ok(Self::scalar_types(&collection))
    }

    pub(super) async fn field_types_for(&self, table: &str) -> Option<FieldTypeMap> {
        let collection = self.collections.get_collection(table).await.ok()??;
        Some(Self::scalar_types(&collection))
    }

    fn scalar_types(collection: &schema::CollectionVersion) -> FieldTypeMap {
        use schema::FieldKind;

        let mut types = FieldTypeMap::with_capacity(collection.fields.len());
        for field in &collection.fields {
            if let FieldKind::Scalar(scalar) = &field.kind {
                types.insert(field.name.clone(), *scalar);
            }
        }
        types
    }

    async fn handle_upsert(
        &self,
        table_name: String,
        rows: Vec<UpsertRow>,
        returning: Option<String>,
        txn_id: Option<&str>,
        caller: Option<Caller>,
    ) -> PgWireResult<Response> {
        let collection = self
            .returning_collection(&table_name, returning.as_deref())
            .await?
            .map(|(schema, _)| schema);
        if let Some(id) = txn_id {
            let outcome = Self::run_upsert_rows(
                self.executor.as_ref(),
                &table_name,
                &rows,
                Some(id),
                caller.as_ref(),
                returning.is_some(),
            )
            .await?;
            return Self::encode_mutation_result(
                collection.zip(returning.as_deref()),
                MutationKind::Insert,
                &outcome.docs,
                outcome.row_count,
            );
        }

        // A pgwire response owns a stream and cannot travel through the
        // batch's JSON result. Keep only the last attempt's encoded response
        // and expose it only after the engine reports a durable commit.
        const WIRE_ABORT: &str = "upsert statement failed";
        let reply = Arc::new(regolith::sync::ArrayQueue::new(1));
        let slot = reply.clone();
        let context = super::session_context(caller.as_ref());
        let plan = Arc::new((table_name, rows, caller, collection, returning));
        let operation: query::executor::AtomicOperation = Arc::new(move |executor| {
            let plan = plan.clone();
            let slot = slot.clone();
            Box::pin(async move {
                drop(slot.pop());
                let (table, rows, caller, schema, fields) = plan.as_ref();
                let response = Self::run_upsert_rows(
                    executor.as_ref(),
                    table,
                    rows,
                    None,
                    caller.as_ref(),
                    fields.is_some(),
                )
                .await
                .and_then(|outcome| {
                    Self::encode_mutation_result(
                        schema.clone().zip(fields.as_deref()),
                        MutationKind::Insert,
                        &outcome.docs,
                        outcome.row_count,
                    )
                });
                let success = response.is_ok();
                slot.push(response)
                    .map_err(|_| query::QueryError::execution("overlapping upsert attempts"))?;
                if !success {
                    // Abort this attempt, retaining the original wire error.
                    return Err(query::QueryError::execution(WIRE_ABORT));
                }
                Ok(serde_json::Value::Null)
            })
        });
        let commit = self.executor.execute_atomic(context, operation).await;
        match (commit, reply.pop()) {
            // Only our own abort carries a wire error. In particular, an
            // input miss may have been followed by a refusal outside the attempt.
            (Err(query::QueryError::Execution(reason)), Some(Err(error)))
                if reason == WIRE_ABORT =>
            {
                Err(error)
            }
            (Err(error), _) => Err(upsert_error(&[
                query::QueryResponseError::from_query_error(error),
            ])),
            (Ok(_), Some(Ok(response))) => Ok(response),
            (Ok(_), _) => Err(pg_error("XX000", "missing committed upsert result".into())),
        }
    }

    /// Run every row's check and its insert or update, in order, in one
    /// transaction, collecting the returned documents when RETURNING asks for
    /// them.
    async fn run_upsert_rows(
        executor: &dyn query::QueryExecutor,
        table_name: &str,
        rows: &[UpsertRow],
        txn_id: Option<&str>,
        caller: Option<&Caller>,
        collect_docs: bool,
    ) -> PgWireResult<UpsertOutcome> {
        let mut outcome = UpsertOutcome {
            docs: Vec::new(),
            row_count: 0,
        };

        let insert_name = format!("add_{table_name}");
        let update_name = format!("update_{table_name}");
        for row in rows {
            let exists = if let Some(check) = &row.check_graphql {
                debug!(check_graphql = %check, "Upsert: checking for existing row");
                let check_response = Self::execute_on(executor, check, txn_id, caller).await?;
                if check_response.has_errors() {
                    // A failed existence check is not a miss: inserting on it
                    // would turn a failed statement into an apparent success.
                    return Err(upsert_error(&check_response.errors));
                }
                check_response
                    .data
                    .as_ref()
                    .and_then(|d| d.get(table_name))
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| !arr.is_empty())
            } else {
                false
            };

            let (graphql, mutation_name) = match (exists, &row.update_graphql) {
                (true, Some(update_graphql)) => {
                    debug!(graphql = %update_graphql, "Upsert: row exists, updating");
                    (update_graphql, update_name.as_str())
                }
                (true, None) => {
                    debug!("Upsert: DO NOTHING and the row exists, skipping it");
                    continue;
                }
                _ => {
                    debug!(graphql = %row.insert_graphql, "Upsert: no existing row, inserting");
                    (&row.insert_graphql, insert_name.as_str())
                }
            };

            let mut response = Self::execute_on(executor, graphql, txn_id, caller).await?;
            if response.has_errors() {
                return Err(upsert_error(&response.errors));
            }
            if let Some(docs) = response
                .data
                .as_mut()
                .and_then(|d| d.get_mut(mutation_name))
                .and_then(|v| v.as_array_mut())
            {
                outcome.row_count += docs.len();
                if collect_docs {
                    if outcome.docs.is_empty() {
                        outcome.docs = std::mem::take(docs);
                    } else {
                        outcome.docs.append(docs);
                    }
                }
            }
        }

        Ok(outcome)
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
