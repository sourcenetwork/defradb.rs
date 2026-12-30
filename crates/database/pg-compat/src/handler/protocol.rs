use std::fmt::Debug;
use std::sync::Arc;

use async_trait::async_trait;
use futures::{Sink, SinkExt};
use pgwire::api::portal::Portal;
use pgwire::api::query::{send_ready_for_query, ExtendedQueryHandler, SimpleQueryHandler};
use pgwire::api::results::{
    DescribePortalResponse, DescribeStatementResponse, FieldInfo, Response,
};
use pgwire::api::stmt::{QueryParser, StoredStatement};
use pgwire::api::store::PortalStore;
use pgwire::api::PgWireConnectionState;
use pgwire::api::{ClientInfo, ClientPortalStore, PgWireServerHandlers, Type, DEFAULT_NAME};
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::extendedquery::{Bind, BindComplete, Sync as PgSync};
use pgwire::messages::simplequery::Query;
use pgwire::messages::PgWireBackendMessage;
use tracing::debug;

use crate::bridge::dml::{describe_target, DescribeTarget};
use crate::bridge::{
    count_params, is_system_catalog_query, is_transaction_control, substitute_params,
};
use crate::encode;
use crate::PgCompatError;

use super::auth::DIDAuthHandler;
use super::{pg_error, DefraQueryHandler};

// ── Simple Query Protocol ──

#[async_trait]
impl SimpleQueryHandler for DefraQueryHandler {
    async fn on_query<C>(&self, client: &mut C, query: Query) -> PgWireResult<()>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        // pgwire skips do_query for an empty Simple Query. It still ends
        // the implicit pipeline and returns ReadyForQuery.
        if self.implicit(client) && matches!(query.query.trim(), "" | ";") {
            self.check_session(client)?;
            self.commit_pipeline(client).await?;
        }
        self._on_query(client, query).await
    }

    async fn do_query<C>(&self, client: &mut C, query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        debug!(sql = query, "PG simple query received");
        let resp = self.execute_sql(client, query).await?;
        Ok(vec![resp])
    }
}

// ── Query Parser for Extended Protocol ──

pub struct DefraQueryParser;

/// A prepared statement: its SQL text and the parameter arity Parse fixed.
///
/// The arity is the client's declared type count raised to the highest
/// placeholder the text names, so every Describe and Bind sees one number.
#[derive(Debug, Clone)]
pub struct PreparedSql {
    pub sql: String,
    pub arity: usize,
}

#[async_trait]
impl QueryParser for DefraQueryParser {
    type Statement = PreparedSql;

    async fn parse_sql<C>(
        &self,
        _client: &C,
        sql: &str,
        types: &[Option<Type>],
    ) -> PgWireResult<Self::Statement>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let highest = count_params(sql).map_err(|error| match error {
            PgCompatError::InvalidParameterNumber => pg_error("42P02", error.to_string()),
            other => pg_error("42601", other.to_string()),
        })?;
        Ok(PreparedSql {
            sql: sql.to_string(),
            arity: types.len().max(usize::from(highest)),
        })
    }

    fn get_parameter_types(&self, stmt: &Self::Statement) -> PgWireResult<Vec<Type>> {
        // Declarations determine the slot count, not the types: the bridge
        // takes text even for unspecified types and gaps below the highest slot.
        Ok(vec![Type::TEXT; stmt.arity])
    }

    fn get_result_schema(
        &self,
        _stmt: &Self::Statement,
        _column_format: Option<&pgwire::api::portal::Format>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        Ok(vec![])
    }
}

// ── Extended Query Protocol ──

#[async_trait]
impl ExtendedQueryHandler for DefraQueryHandler {
    type Statement = PreparedSql;
    type QueryParser = DefraQueryParser;

    fn query_parser(&self) -> Arc<Self::QueryParser> {
        self.parser.clone()
    }

    async fn on_sync<C>(&self, client: &mut C, _: PgSync) -> PgWireResult<()>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        client.portal_store().clear_portals();
        if self.implicit(client) {
            // AwaitingSync also covers errors before do_query, e.g. a missing portal.
            if matches!(client.state(), PgWireConnectionState::AwaitingSync) {
                self.abandon_open_txn();
            } else {
                self.check_session(client)?;
                self.commit_pipeline(client).await?;
            }
        }
        send_ready_for_query(client, client.transaction_status()).await
    }

    async fn on_bind<C>(&self, client: &mut C, message: Bind) -> PgWireResult<()>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let named = message.statement_name.as_deref();
        let name = named.unwrap_or(DEFAULT_NAME);
        let Some(statement) = client.portal_store().get_statement(name) else {
            return Err(PgWireError::StatementNotFound(name.to_owned()));
        };
        let (got, want) = (message.parameters.len(), statement.statement.arity);
        if got != want {
            return Err(pg_error(
                "08P01",
                format!(
                    "bind message supplies {got} parameters, but prepared statement \"{}\" requires {want}",
                    named.unwrap_or("")
                ),
            ));
        }
        let portal = Portal::try_new(&message, statement)?;
        client.portal_store().put_portal(Arc::new(portal));
        client
            .send(PgWireBackendMessage::BindComplete(BindComplete::new()))
            .await?;
        Ok(())
    }

    async fn do_query<C>(
        &self,
        client: &mut C,
        portal: &Portal<Self::Statement>,
        _max_rows: usize,
    ) -> PgWireResult<Response>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let raw_sql = &portal.statement.statement.sql;
        let params = extract_params(portal);
        let sql = substitute_params(raw_sql, &params);

        debug!(raw_sql, substituted = %sql, "PG extended query received");

        self.execute_statement(client, &sql, true).await
    }

    async fn do_describe_statement<C>(
        &self,
        client: &mut C,
        target: &StoredStatement<Self::Statement>,
    ) -> PgWireResult<DescribeStatementResponse>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        self.check_session(client)?;
        let sql = &target.statement.sql;
        let param_types = self.parser.get_parameter_types(&target.statement)?;

        let fields = self.build_field_infos_for_describe(client, sql).await?;
        Ok(DescribeStatementResponse::new(param_types, fields))
    }

    async fn do_describe_portal<C>(
        &self,
        client: &mut C,
        target: &Portal<Self::Statement>,
    ) -> PgWireResult<DescribePortalResponse>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        self.check_session(client)?;
        let sql = &target.statement.statement.sql;

        if is_transaction_control(sql) {
            return Ok(DescribePortalResponse::new(vec![]));
        }

        // Use the same concrete values as Execute, never statement placeholders.
        let bound;
        let sql = if target.parameters.is_empty() {
            sql.as_str()
        } else {
            bound = substitute_params(sql, &extract_params(target));
            &bound
        };
        if is_system_catalog_query(&target.statement.statement.sql) {
            let fields = match crate::bridge::catalog_classification(sql) {
                crate::bridge::CatalogStatement::Planned(plan) => encode::catalog_fields(&plan),
                _ => vec![],
            };
            return Ok(DescribePortalResponse::new(fields));
        }
        let fields = self.build_field_infos_for_describe(client, sql).await?;
        Ok(DescribePortalResponse::new(fields))
    }
}

impl DefraQueryHandler {
    pub(super) async fn build_field_infos_for_describe<C>(
        &self,
        client: &C,
        sql: &str,
    ) -> PgWireResult<Vec<FieldInfo>>
    where
        C: ClientInfo + Sync,
    {
        if is_transaction_control(sql) {
            return Ok(vec![]);
        }
        if is_system_catalog_query(sql) {
            return Ok(encode::describe_system_catalog(sql));
        }

        let table_name = match describe_target(sql).map_err(super::translation_error)? {
            DescribeTarget::NoData => return Ok(vec![]),
            DescribeTarget::Synthetic => return Ok(encode::describe_synthetic_query(sql)),
            DescribeTarget::Table(name) => name,
            DescribeTarget::Join(plan) => {
                let txn_id = self.txn_id();
                let caller = super::auth::session_caller(client);
                return self
                    .describe_join(plan, txn_id.as_deref(), caller.as_ref())
                    .await;
            }
        };

        let collection = match self.collections.get_collection(&table_name).await {
            Ok(Some(col)) => col,
            _ => return Ok(vec![]),
        };

        let columns = {
            let select_cols = encode::extract_select_columns(sql);
            if select_cols.is_empty() {
                encode::extract_returning_columns(sql)
            } else {
                select_cols
            }
        };

        if columns.is_empty() || columns.iter().any(|c| c == "*") {
            return Ok(encode::build_field_infos_from_collection(&collection));
        }

        Ok(encode::build_field_infos_for_columns(&collection, &columns))
    }
}

// ── Handler Factory ──

pub struct DefraHandlerFactory {
    handler: Arc<DefraQueryHandler>,
    auth_handler: Arc<DIDAuthHandler>,
}

impl DefraHandlerFactory {
    pub fn new(handler: Arc<DefraQueryHandler>, auth_handler: Arc<DIDAuthHandler>) -> Self {
        Self {
            handler,
            auth_handler,
        }
    }
}

impl PgWireServerHandlers for DefraHandlerFactory {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        self.handler.clone()
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        self.handler.clone()
    }

    fn startup_handler(&self) -> Arc<impl pgwire::api::auth::StartupHandler> {
        self.auth_handler.clone()
    }
}

// ── Helpers ──

fn extract_params(portal: &Portal<PreparedSql>) -> Vec<Option<String>> {
    portal
        .parameters
        .iter()
        .map(|p| {
            p.as_ref()
                .map(|bytes| String::from_utf8_lossy(bytes).to_string())
        })
        .collect()
}
