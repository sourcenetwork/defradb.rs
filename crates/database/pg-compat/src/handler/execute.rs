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
use crate::error::PgCompatError;
use crate::metadata::{DdlChange, IndexInfo, ParsedForeignKey, PrimaryKeyInfo};

use super::auth;
use super::{
    access_error, cascade, format_errors, pg_error, session_context, DefraQueryHandler, Mutation,
    TXN_ID_KEY,
};

/// What the rows of one `INSERT ... ON CONFLICT` produced.
struct UpsertOutcome {
    /// The documents the mutations returned, in row order.
    docs: Vec<serde_json::Value>,
    row_count: usize,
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
                let staged = Self::staged_ddl(client)?;
                return self.handle_catalog_plan(*plan, &staged).await;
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
        // Translation keeps only the ordinary index metadata. Check the modifier
        // while the parsed statement and the session transaction are both available.
        if matches!(&parsed, sqlparser::ast::Statement::CreateIndex(index) if index.concurrently) {
            return Err(if client.metadata().contains_key(TXN_ID_KEY) {
                pg_error(
                    "25001",
                    "CREATE INDEX CONCURRENTLY cannot run inside a transaction block".into(),
                )
            } else {
                pg_error("0A000", "CREATE INDEX CONCURRENTLY is not supported".into())
            });
        }
        let statement = match self.translate_sql(parsed).await {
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
                        // Keep the same foreign keys from dispatch through discovery,
                        // those the session's own transaction registered among them.
                        // Do not hold an Atom guard across database awaits.
                        let staged = Self::staged_ddl(client)?;
                        let references =
                            self.ddl_view(&staged, |meta| meta.cascade_references(&table_name));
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
                self.authorize_foreign_keys(
                    &table_name,
                    Referencing::NotYet,
                    &inline_foreign_keys,
                    caller.as_ref(),
                )
                .await?;
                // The login may have ended while the references were checked.
                self.check_session(client)?;
                let created = self.handle_create_table(&sdl, caller.as_ref()).await?;
                // The permission may have been withdrawn, or the table dropped,
                // while the table was made: the reference is registered on what
                // holds now, for the collections the names mean now, the table
                // made among them.
                let bound = match inline_foreign_keys.is_empty() {
                    true => Vec::new(),
                    false => {
                        // The login may have ended while the table was made.
                        self.check_session(client)?;
                        self.authorize_foreign_keys(
                            &table_name,
                            Referencing::Made,
                            &inline_foreign_keys,
                            caller.as_ref(),
                        )
                        .await?
                    }
                };
                // Nothing waits between this and the registration but the
                // session's own end.
                self.check_session(client)?;
                let mut changes = Vec::with_capacity(1 + inline_foreign_keys.len());
                if !primary_key_columns.is_empty() {
                    changes.push(DdlChange::PrimaryKey(PrimaryKeyInfo {
                        table_name: table_name.clone(),
                        columns: primary_key_columns,
                    }));
                }
                changes.extend(inline_foreign_keys.iter().map(|fk| {
                    DdlChange::foreign_key(
                        &table_name,
                        bound_to(&bound, &table_name),
                        fk,
                        bound_to(&bound, &fk.to_table),
                    )
                }));
                self.register_ddl(client, &changes)?;
                Ok(created)
            }
            SqlStatement::CreateIndex {
                index_name,
                table_name,
                columns,
            } => {
                if let Some(index_name) = index_name {
                    let index = DdlChange::Index(IndexInfo {
                        index_name,
                        table_name,
                        columns,
                    });
                    self.register_ddl(client, &[index])?;
                }
                debug!(sql, "DDL CREATE INDEX accepted");
                Ok(encode::encode_empty_response("CREATE INDEX"))
            }
            SqlStatement::AlterTable {
                table_name,
                foreign_keys,
            } => {
                let bound = self
                    .authorize_foreign_keys(
                        &table_name,
                        Referencing::Named,
                        &foreign_keys,
                        caller.as_ref(),
                    )
                    .await?;
                // Nothing waits between this and the registration but the
                // session's own end.
                self.check_session(client)?;
                let changes: Vec<_> = foreign_keys
                    .iter()
                    .map(|fk| {
                        DdlChange::foreign_key(
                            &table_name,
                            bound_to(&bound, &table_name),
                            fk,
                            bound_to(&bound, &fk.to_table),
                        )
                    })
                    .collect();
                self.register_ddl(client, &changes)?;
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
        let primary = match bridge::statement_table(&statement) {
            Some(name) => self.field_types_for(&name).await,
            None => None,
        };
        bridge::translate_statement(&statement, primary.as_ref()).map_err(super::translation_error)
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

    /// Create the collection `sdl` defines as the session that sent the
    /// statement, so a node with access control on decides by that session's
    /// identity and records it as the collection's creator.
    pub(crate) async fn handle_create_table(
        &self,
        sdl: &str,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        let mgr = self.schema_manager.as_ref().ok_or_else(|| {
            pg_error(
                "0A000",
                "CREATE TABLE not supported: no schema manager configured".to_string(),
            )
        })?;

        debug!(sdl, "Creating collection from DDL");
        mgr.add_collection(&session_context(caller), sdl)
            .await
            .map_err(|e| match e {
                PgCompatError::NotAuthorized(message) => pg_error("42501", message),
                e => pg_error("42000", e.to_string()),
            })?;

        Ok(encode::encode_empty_response("CREATE TABLE"))
    }

    /// A reference between two tables makes a delete of one remove rows of
    /// the other, so registering it changes both: the caller needs
    /// `patch-collection` on each, as a patch of both collections would, and
    /// node-wide for a table that does not exist yet, which the reference
    /// will apply to once it does. `referencing` is the table the reference
    /// belongs to, checked as `state` says. Returns the collection each table
    /// checked is, or `None` for one that is not yet: the reference is
    /// registered for those and no others.
    async fn authorize_foreign_keys(
        &self,
        referencing: &str,
        state: Referencing,
        foreign_keys: &[ParsedForeignKey],
        caller: Option<&Caller>,
    ) -> PgWireResult<Vec<(String, Option<String>)>> {
        let mut tables = Vec::new();
        if state != Referencing::NotYet && !foreign_keys.is_empty() {
            tables.push(referencing);
        }
        for foreign_key in foreign_keys {
            let table = foreign_key.to_table.as_str();
            if !tables.contains(&table) && (state != Referencing::NotYet || table != referencing) {
                tables.push(table);
            }
        }
        let context = session_context(caller);
        let permission = acp::nac::NodePermission::CollectionPatch;
        let mut bound = Vec::with_capacity(tables.len());
        for table in tables {
            let collection = self
                .collections
                .get_collection(table)
                .await
                .map_err(|e| pg_error("XX000", e.to_string()))?;
            if collection.is_none() && state == Referencing::Made && table == referencing {
                return Err(pg_error(
                    "42P01",
                    format!("relation \"{table}\" does not exist"),
                ));
            }
            match &collection {
                Some(collection) => {
                    self.executor
                        .check_collection_access_as(&context, &collection.collection_id, permission)
                        .await
                }
                None => {
                    self.executor
                        .check_node_access_as(&context, permission)
                        .await
                }
            }
            .map_err(access_error)?;
            bound.push((
                table.to_owned(),
                collection.map(|collection| collection.collection_id.clone()),
            ));
        }
        Ok(bound)
    }
}

/// Where the table a reference belongs to stands when the reference is
/// checked.
#[derive(Clone, Copy, PartialEq)]
enum Referencing {
    /// A `CREATE TABLE` is about to make it, so it is not checked yet.
    NotYet,
    /// An `ALTER TABLE` names it, as a reference names a table that may not
    /// exist yet.
    Named,
    /// A `CREATE TABLE` made it: it is checked, and one that is gone by then
    /// is no table, to every caller whatever they may do node-wide.
    Made,
}

/// The collection `table` was in `bound`, if it was one.
fn bound_to(bound: &[(String, Option<String>)], table: &str) -> Option<String> {
    bound
        .iter()
        .find(|(name, _)| name == table)
        .and_then(|(_, id)| id.clone())
}
