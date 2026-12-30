pub(crate) mod auth;
mod cascade;
pub(crate) mod catalog;
mod execute;
mod protocol;
mod query_aggregate;
mod query_distinct;
mod query_join;
mod query_set_ops;

use std::sync::Arc;

use identity::auth::{request_context, Caller};
use kovan::{Atom, AtomOption};
use pgwire::api::results::{Response, Tag};
use pgwire::api::ClientInfo;
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::response::TransactionStatus;

use query::{CollectionProvider, QueryExecutor, QueryRequest, TransactionHandle};
use tracing::debug;

use crate::bridge::MutationKind;
use crate::encode;
use crate::metadata::DdlMetadata;

pub(crate) use cascade::CascadeChildError;
pub use protocol::DefraHandlerFactory;
use protocol::DefraQueryParser;

fn session_context(caller: Option<&Caller>) -> defra_core::RequestContext {
    request_context(caller.map(|c| &c.did), None, caller.map(|c| c.expires_at))
}

/// Trait for creating DefraDB schemas from SQL DDL.
#[async_trait::async_trait]
pub trait SchemaManager: Send + Sync {
    /// Add a schema from a GraphQL SDL string.
    async fn add_collection(&self, sdl: &str) -> crate::Result<()>;
}

/// Handler for Postgres wire protocol queries.
///
/// Translates SQL to GraphQL, executes via QueryExecutor, and encodes results.
/// Implements both SimpleQueryHandler and ExtendedQueryHandler.
pub struct DefraQueryHandler {
    executor: Arc<dyn QueryExecutor>,
    collections: Arc<dyn CollectionProvider>,
    parser: Arc<DefraQueryParser>,
    schema_manager: Option<Arc<dyn SchemaManager>>,
    ddl_metadata: Arc<Atom<DdlMetadata>>,
    // Shared by pgwire's Simple and Extended handlers for this connection only.
    transaction: AtomOption<TransactionHandle>,
    pub(super) join_memory_bytes: usize,
    #[cfg(test)]
    join_visits: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    join_reads: std::sync::atomic::AtomicUsize,
}

impl DefraQueryHandler {
    pub fn new(
        executor: Arc<dyn QueryExecutor>,
        collections: Arc<dyn CollectionProvider>,
        schema_manager: Option<Arc<dyn SchemaManager>>,
    ) -> Self {
        let parser = Arc::new(DefraQueryParser);
        Self {
            executor,
            collections,
            parser,
            schema_manager,
            ddl_metadata: Arc::new(Atom::new(DdlMetadata::default())),
            transaction: AtomOption::none(),
            join_memory_bytes: crate::DEFAULT_JOIN_MEMORY_BYTES,
            #[cfg(test)]
            join_visits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            join_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    // The server shares the catalog, never the transaction, across sockets.
    pub(super) fn for_connection(&self) -> Self {
        Self {
            executor: self.executor.clone(),
            collections: self.collections.clone(),
            parser: self.parser.clone(),
            schema_manager: self.schema_manager.clone(),
            ddl_metadata: self.ddl_metadata.clone(),
            transaction: AtomOption::none(),
            join_memory_bytes: self.join_memory_bytes,
            #[cfg(test)]
            join_visits: Default::default(),
            #[cfg(test)]
            join_reads: Default::default(),
        }
    }

    fn check_session<C>(&self, client: &mut C) -> PgWireResult<()>
    where
        C: ClientInfo,
    {
        // A FATAL expiry ends the session and abandons its transaction
        // before either Describe or Execute can inspect the snapshot.
        auth::ensure_session_live(client).inspect_err(|_| self.abandon_open_txn())
    }

    async fn execute_graphql(
        &self,
        graphql: impl Into<String>,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<query::QueryResponse> {
        self.execute_request(QueryRequest::new(graphql), txn_id, caller)
            .await
    }

    async fn execute_on(
        executor: &dyn QueryExecutor,
        graphql: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<query::QueryResponse> {
        let request = Self::session_request(QueryRequest::new(graphql), caller);
        Self::execute_request_on(executor, request, txn_id).await
    }

    async fn execute_request(
        &self,
        request: QueryRequest,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<query::QueryResponse> {
        let request = Self::session_request(request, caller);
        Self::execute_request_on(self.executor.as_ref(), request, txn_id).await
    }

    fn session_request(mut request: QueryRequest, caller: Option<&Caller>) -> QueryRequest {
        if let Some(caller) = caller {
            // The statement acts as the session's caller, and only before its
            // login token's exp: the runner refuses it at dispatch after that.
            request = request
                .with_identity(Some(caller.did.clone()))
                .with_context(session_context(Some(caller)));
        }
        request
    }

    async fn execute_request_on(
        executor: &dyn QueryExecutor,
        request: QueryRequest,
        txn_id: Option<&str>,
    ) -> PgWireResult<query::QueryResponse> {
        match txn_id {
            Some(id) => {
                let handle: TransactionHandle = id
                    .parse()
                    .map_err(|e: query::TransactionError| pg_error("XX000", e.to_string()))?;
                Ok(executor.execute_in_txn(request, &handle).await)
            }
            None => Ok(executor.execute(request).await),
        }
    }
}

// -- Core query/mutation handlers --

// A failed guard commit abandons the handle, unlike a direct QueryExecutor call.
fn commit_error(error: query::QueryError) -> PgWireError {
    pg_error(
        "XX000",
        format!("transaction closed after failed commit: {error}"),
    )
}

struct Mutation<'a> {
    graphql: &'a str,
    name: &'a str,
    /// None when the GraphQL selection is only for internal row counting.
    returning: Option<(Arc<schema::CollectionVersion>, &'a str)>,
}

impl DefraQueryHandler {
    async fn handle_query_single(
        &self,
        graphql: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        debug!(graphql, "Translated to GraphQL query");

        let table_name = extract_table_name_from_graphql(graphql);
        let response = self.execute_graphql(graphql, txn_id, caller).await?;

        if response.has_errors() {
            return Err(pg_error("XX000", format_errors(&response.errors)));
        }

        let data = match &response.data {
            Some(d) => d,
            None => return Ok(encode::encode_empty_response("SELECT 0")),
        };

        let docs = match data.get(&table_name) {
            Some(serde_json::Value::Array(arr)) => arr,
            _ => return Ok(encode::encode_empty_response("SELECT 0")),
        };

        let collection = self
            .collections
            .get_collection(&table_name)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?;

        match collection {
            Some(col) => {
                let fields_str = extract_fields_from_graphql(graphql);
                let requested = encode::extract_requested_fields(&fields_str);
                encode::encode_response(docs, &col, &requested)
            }
            None => Err(pg_error(
                "42P01",
                format!("relation \"{}\" does not exist", table_name),
            )),
        }
    }

    async fn handle_mutation_single(
        &self,
        mutation: Mutation<'_>,
        kind: MutationKind,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Response> {
        debug!(graphql = mutation.graphql, "Translated to GraphQL mutation");

        let mut request = QueryRequest::new(mutation.graphql);
        if let MutationKind::Delete { selector, .. } = &kind {
            request.variables = selector.variables();
        }
        let response = self.execute_request(request, txn_id, caller).await?;

        if response.has_errors() {
            return Err(pg_error("XX000", format_errors(&response.errors)));
        }

        let docs = response
            .data
            .as_ref()
            .and_then(|data| data.get(mutation.name))
            .and_then(|docs| docs.as_array())
            .map_or(&[][..], Vec::as_slice);

        Self::encode_mutation_result(mutation.returning, kind, docs, docs.len())
    }

    async fn returning_collection<'a>(
        &self,
        table_name: &str,
        returning: Option<&'a str>,
    ) -> PgWireResult<Option<(Arc<schema::CollectionVersion>, &'a str)>> {
        let Some(fields) = returning else {
            return Ok(None);
        };
        let collection = self
            .collections
            .get_collection(table_name)
            .await
            .map_err(|e| PgWireError::ApiError(Box::new(e)))?
            .ok_or_else(|| {
                pg_error("42P01", format!("relation \"{table_name}\" does not exist"))
            })?;
        Ok(Some((collection, fields)))
    }

    fn encode_mutation_result(
        returning: Option<(Arc<schema::CollectionVersion>, &str)>,
        kind: MutationKind,
        docs: &[serde_json::Value],
        row_count: usize,
    ) -> PgWireResult<Response> {
        if let Some((col, fields_str)) = returning {
            let requested = encode::extract_requested_fields(fields_str);
            let mut response = encode::encode_response(docs, &col, &requested)?;
            if let Response::Query(rows) = &mut response {
                // pgwire appends the number of DataRows to this prefix.
                rows.set_command_tag(match kind {
                    MutationKind::Insert => "INSERT 0",
                    MutationKind::Update => "UPDATE",
                    MutationKind::Delete { .. } => "DELETE",
                });
            }
            return Ok(response);
        }

        Ok(execution_tag(&kind, row_count))
    }

    // pgwire changes its transaction status only for BEGIN and an explicit
    // transaction end. An idle client with a handle owns an implicit group.
    fn implicit(&self, client: &impl ClientInfo) -> bool {
        client.transaction_status() == TransactionStatus::Idle && self.transaction.is_some()
    }

    fn txn_id(&self) -> Option<String> {
        self.transaction.load().map(|handle| handle.to_string())
    }

    async fn begin(&self, client: &(impl ClientInfo + Sync)) -> PgWireResult<()> {
        let handle = self
            .executor
            .begin_txn_as(
                &session_context(auth::session_caller(client).as_ref()),
                false,
            )
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        self.transaction.store_some(handle);
        Ok(())
    }

    async fn handle_begin_single(
        &self,
        client: &(impl ClientInfo + Sync),
    ) -> PgWireResult<Response> {
        if client.transaction_status() != TransactionStatus::Idle {
            return Err(pg_error(
                "25001",
                "there is already a transaction in progress".to_string(),
            ));
        }
        // BEGIN in a pipeline promotes the existing transaction.
        if self.transaction.is_none() {
            self.begin(client).await?;
        }
        Ok(Response::TransactionStart(Tag::new("BEGIN")))
    }

    fn take_transaction(
        &self,
        client: &mut impl ClientInfo,
    ) -> PgWireResult<query::TransactionGuard<'_, dyn QueryExecutor>> {
        let handle = self
            .transaction
            .take()
            .ok_or_else(|| pg_error("25P01", "there is no transaction in progress".to_string()))?;
        let owner = session_context(auth::session_caller(client).as_ref());
        // The guard finalizes or abandons the handle even on failure.
        client.set_transaction_status(TransactionStatus::Idle);
        Ok(query::TransactionGuard::adopt(
            self.executor.as_ref(),
            owner,
            (*handle).clone(),
        ))
    }

    async fn handle_commit_single(
        &self,
        client: &mut (impl ClientInfo + Send),
    ) -> PgWireResult<Response> {
        self.take_transaction(client)?
            .commit()
            .await
            .map_err(commit_error)?;
        Ok(Response::TransactionEnd(Tag::new("COMMIT")))
    }

    async fn handle_discard_single(
        &self,
        client: &mut (impl ClientInfo + Send),
    ) -> PgWireResult<Response> {
        self.take_transaction(client)?
            .discard()
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        Ok(Response::TransactionEnd(Tag::new("ROLLBACK")))
    }

    fn abandon_open_txn(&self) {
        if let Some(handle) = self.transaction.take() {
            self.executor.abandon_txn(&handle);
        }
    }
}

impl Drop for DefraQueryHandler {
    fn drop(&mut self) {
        // Includes EOF, a failed socket write, and cancellation before Sync.
        self.abandon_open_txn();
    }
}

// -- Helpers --

fn execution_tag(kind: &MutationKind, row_count: usize) -> Response {
    let tag = match kind {
        MutationKind::Insert => Tag::new("INSERT").with_oid(0).with_rows(row_count),
        MutationKind::Update => Tag::new("UPDATE").with_rows(row_count),
        MutationKind::Delete { .. } => Tag::new("DELETE").with_rows(row_count),
    };
    Response::Execution(tag)
}

fn translation_error(err: crate::error::PgCompatError) -> PgWireError {
    let code = match err {
        crate::error::PgCompatError::DuplicateAlias(_) => "42712",
        crate::error::PgCompatError::MissingFromEntry(_)
        | crate::error::PgCompatError::MissingRelation(_) => "42P01",
        crate::error::PgCompatError::AmbiguousColumn(_) => "42702",
        crate::error::PgCompatError::UnsupportedSetOperand => "0A000",
        _ => "42601",
    };
    pg_error(code, err.to_string())
}

fn pg_error(code: &str, message: String) -> PgWireError {
    PgWireError::UserError(Box::new(pgwire::error::ErrorInfo::new(
        "ERROR".to_owned(),
        code.to_owned(),
        message,
    )))
}

fn format_errors(errors: &[query::QueryResponseError]) -> String {
    errors
        .iter()
        .map(|e| e.message.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Extract table name from GraphQL: "query { TableName(...) { ... } }" or "mutation { ... }"
fn extract_table_name_from_graphql(gql: &str) -> String {
    let after_brace = gql.find('{').map(|i| &gql[i + 1..]).unwrap_or(gql);
    let trimmed = after_brace.trim_start();
    trimmed
        .split(|c: char| c == '(' || c == '{' || c.is_whitespace())
        .next()
        .unwrap_or("")
        .to_string()
}

/// Extract field list from GraphQL: "query { Table(...) { field1 field2 } }"
fn extract_fields_from_graphql(gql: &str) -> String {
    let trimmed = gql.trim().trim_end_matches('}').trim();
    if let Some(last_open) = trimmed.rfind('{') {
        let fields_section = &trimmed[last_open + 1..];
        let fields = fields_section.trim().trim_end_matches('}').trim();
        return fields.to_string();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_table_from_graphql() {
        assert_eq!(
            extract_table_name_from_graphql("query { User(filter: {age: {_gt: 25}}) { name } }"),
            "User"
        );
        assert_eq!(
            extract_table_name_from_graphql("query { User { name age } }"),
            "User"
        );
    }

    #[test]
    fn extract_table_from_mutation() {
        assert_eq!(
            extract_table_name_from_graphql(
                "mutation { add_User(input: {name: \"Alice\"}) { _docID } }"
            ),
            "add_User"
        );
    }

    #[test]
    fn extract_fields() {
        let fields =
            extract_fields_from_graphql("query { User(filter: {age: {_gt: 25}}) { name age } }");
        assert_eq!(fields, "name age");
    }

    #[test]
    fn extract_fields_from_mutation() {
        let fields = extract_fields_from_graphql(
            "mutation { add_User(input: {name: \"Alice\"}) { _docID name } }",
        );
        assert_eq!(fields, "_docID name");
    }
}
