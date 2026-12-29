pub(crate) mod auth;
mod cascade;
pub(crate) mod catalog;
mod ddl;
mod execute;
mod protocol;
mod query_aggregate;
mod query_distinct;
mod query_join;
mod query_set_ops;
mod references;
#[cfg(test)]
mod test_client;

use std::sync::Arc;

use futures::Sink;
use identity::auth::{request_context, Caller};
use kovan::Atom;
use pgwire::api::results::{Response, Tag};
use pgwire::api::ClientInfo;
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use query::{CollectionProvider, QueryExecutor, QueryRequest, TransactionHandle};
use rapidhash::{HashMapExt, RapidHashMap};
use tracing::debug;

use crate::bridge::MutationKind;
use crate::encode;
use crate::metadata::DdlMetadata;

pub(crate) use cascade::CascadeChildError;
pub use protocol::DefraHandlerFactory;
use protocol::DefraQueryParser;

const TXN_ID_KEY: &str = "txn_id";

fn session_context(caller: Option<&Caller>) -> defra_core::RequestContext {
    request_context(caller.map(|c| &c.did), None, caller.map(|c| c.expires_at))
}

/// Handler for Postgres wire protocol queries.
///
/// Translates SQL to GraphQL, executes via QueryExecutor, and encodes results.
/// Implements both SimpleQueryHandler and ExtendedQueryHandler.
pub struct DefraQueryHandler {
    executor: Arc<dyn QueryExecutor>,
    collections: Arc<dyn CollectionProvider>,
    parser: Arc<DefraQueryParser>,
    ddl_metadata: Arc<Atom<DdlMetadata>>,
    handed_over: Arc<references::HandedOverChanges>,
    pub(super) join_memory_bytes: usize,
    #[cfg(test)]
    join_visits: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    join_reads: std::sync::atomic::AtomicUsize,
}

impl DefraQueryHandler {
    pub fn new(executor: Arc<dyn QueryExecutor>, collections: Arc<dyn CollectionProvider>) -> Self {
        let parser = Arc::new(DefraQueryParser);
        Self {
            executor,
            collections,
            parser,
            ddl_metadata: Arc::new(Atom::new(DdlMetadata::default())),
            handed_over: Arc::new(Atom::new(RapidHashMap::new())),
            join_memory_bytes: crate::DEFAULT_JOIN_MEMORY_BYTES,
            #[cfg(test)]
            join_visits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            join_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn check_session<C>(&self, client: &mut C) -> PgWireResult<()>
    where
        C: ClientInfo,
    {
        // A FATAL expiry ends the session and abandons its transaction
        // before either Describe or Execute can inspect the snapshot.
        auth::ensure_session_live(client).inspect_err(|_| self.abandon_open_txn(client))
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
        error_code(&error, "XX000"),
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
    /// The collections a statement of the session reads: the open
    /// transaction's own, which hold what it created, altered and dropped,
    /// and the committed ones outside a transaction.
    pub(super) fn collections_for(
        &self,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Arc<dyn CollectionProvider>> {
        let Some(id) = txn_id else {
            return Ok(Arc::clone(&self.collections));
        };
        let handle = id
            .parse::<TransactionHandle>()
            .map_err(|error| pg_error("XX000", error.to_string()))?;
        self.executor
            .collections_in_txn(session_context(caller), &handle)
            .map_err(|error| PgWireError::ApiError(Box::new(error)))
    }

    /// What a failed query of `table` answers: `42P01` when the session's
    /// collections have no such table, and the response's own error otherwise.
    async fn missing_table_or(
        &self,
        table: &str,
        response: &query::QueryResponse,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireError {
        let known = match self.collections_for(txn_id, caller) {
            Ok(collections) => collections.get_collection(table).await,
            Err(error) => return error,
        };
        match known {
            Ok(None) => pg_error("42P01", format!("relation \"{table}\" does not exist")),
            _ => response_error(&response.errors),
        }
    }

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
            return Err(self
                .missing_table_or(&table_name, &response, txn_id, caller)
                .await);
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
            .collections_for(txn_id, caller)?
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
            return Err(response_error(&response.errors));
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
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<Option<(Arc<schema::CollectionVersion>, &'a str)>> {
        let Some(fields) = returning else {
            return Ok(None);
        };
        let collection = self
            .collections_for(txn_id, caller)?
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

    async fn handle_begin_single<C>(&self, client: &mut C) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        if client.metadata().contains_key(TXN_ID_KEY) {
            return Err(pg_error(
                "25001",
                "there is already a transaction in progress".to_string(),
            ));
        }

        let owner = session_context(auth::session_caller(client).as_ref());
        let handle = self
            .executor
            .begin_txn_as(&owner, false)
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        // The guard abandons the transaction if this future is dropped, or
        // a registration is refused, before the session owns it.
        let guard = query::TransactionGuard::adopt(self.executor.as_ref(), owner.clone(), handle);
        let handle = guard.handle().cloned().ok_or_else(|| {
            pg_error(
                "XX000",
                "the transaction began without a handle".to_string(),
            )
        })?;
        // The hook that publishes what the block registers is the first the
        // transaction registers, so it is the first its commit runs once
        // it is durable, ahead of the hooks its statements register. What
        // takes a hand-over back is registered with it, so the transaction
        // owns the hand-over whatever happens to its caller.
        let txn_id = handle.to_string();
        self.executor
            .on_commit_in_txn(&owner, &handle, self.publication(txn_id.clone()))
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        self.executor
            .on_abort_in_txn(&owner, &handle, self.withdrawal(txn_id.clone()))
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;
        guard.into_handle();

        client.metadata_mut().insert(TXN_ID_KEY.to_string(), txn_id);

        Ok(Response::TransactionStart(Tag::new("BEGIN")))
    }

    async fn handle_commit_single<C>(&self, client: &mut C) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        let txn_id =
            client.metadata().get(TXN_ID_KEY).cloned().ok_or_else(|| {
                pg_error("25P01", "there is no transaction in progress".to_string())
            })?;

        let handle: TransactionHandle = txn_id
            .parse()
            .map_err(|e: query::TransactionError| pg_error("XX000", e.to_string()))?;

        let staged = Self::staged_ddl(client)?;
        let owner = session_context(auth::session_caller(client).as_ref());
        client.metadata_mut().remove(TXN_ID_KEY);
        Self::drop_staged_ddl(client);
        // The guard finalizes or abandons the handle even on failure. Report
        // errors outside the block so the next statement can start afresh.
        client.set_transaction_status(pgwire::messages::response::TransactionStatus::Idle);
        // What the block registered is published by the hook `BEGIN`
        // registered, the first thing the commit does once it is durable:
        // nothing awaits between the two, so no other session reads the
        // block's rows without the references that came with them (a reader
        // that starts in the few instructions between the two can still miss
        // them). The hand-over belongs to the transaction: it is published if
        // the commit lands, even when this future is dropped before it
        // returns, and taken back if the transaction ends without committing.
        let guard =
            query::TransactionGuard::adopt(self.executor.as_ref(), owner.clone(), handle.clone());
        let handed = !staged.is_empty();
        if handed {
            self.hand_over(txn_id.clone(), staged);
        }
        if let Err(error) = guard.commit().await {
            // A commit that failed takes the hand-over back here, not when the
            // future is dropped (a commit that lands after that must still
            // publish), and not only by the abort callback, which never runs
            // for a transaction that had ended already.
            if handed {
                self.take_back(&txn_id);
            }
            return Err(commit_error(error));
        }

        Ok(Response::TransactionEnd(Tag::new("COMMIT")))
    }

    async fn handle_discard_single<C>(&self, client: &mut C) -> PgWireResult<Response>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
    {
        let txn_id =
            client.metadata().get(TXN_ID_KEY).cloned().ok_or_else(|| {
                pg_error("25P01", "there is no transaction in progress".to_string())
            })?;

        let handle: TransactionHandle = txn_id
            .parse()
            .map_err(|e: query::TransactionError| pg_error("XX000", e.to_string()))?;

        let owner = session_context(auth::session_caller(client).as_ref());
        client.metadata_mut().remove(TXN_ID_KEY);
        Self::drop_staged_ddl(client);
        client.set_transaction_status(pgwire::messages::response::TransactionStatus::Idle);
        query::TransactionGuard::adopt(self.executor.as_ref(), owner, handle)
            .discard()
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;

        Ok(Response::TransactionEnd(Tag::new("ROLLBACK")))
    }

    /// Drops the session's open transaction, if any, without committing it:
    /// a session ending without a ROLLBACK leaves nothing registered. What
    /// the transaction staged stays in the metadata of the closed connection,
    /// where nothing reads it, and is never published.
    fn abandon_open_txn<C>(&self, client: &mut C)
    where
        C: ClientInfo,
    {
        let Some(txn_id) = client.metadata_mut().remove(TXN_ID_KEY) else {
            return;
        };
        if let Ok(handle) = txn_id.parse::<TransactionHandle>() {
            self.executor.abandon_txn(&handle);
        }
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
        crate::error::PgCompatError::UnsupportedSetOperand
        | crate::error::PgCompatError::NotSupported(_) => "0A000",
        crate::error::PgCompatError::UndefinedColumn(_) => "42703",
        crate::error::PgCompatError::MultiplePrimaryKeys(_) => "42P16",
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

/// What a refused or failed operation of the executor answers, by the kind
/// the executor reports it as: a duplicate key is `23505`, a refusal `42501`
/// and a lost conflict `40001`. Any other failure is `fallback`.
fn query_error(error: query::QueryError, fallback: &str) -> PgWireError {
    pg_error(error_code(&error, fallback), error.to_string())
}

fn error_code<'a>(error: &query::QueryError, fallback: &'a str) -> &'a str {
    match error {
        query::QueryError::UniqueViolation(_) => "23505",
        query::QueryError::AccessRefused(_) | query::QueryError::PermissionDenied(_) => "42501",
        query::QueryError::TransactionConflict(_)
        | query::QueryError::TransactionRetryExhausted(_)
        | query::QueryError::Transaction(query::TransactionError::Conflict(_)) => "40001",
        _ => fallback,
    }
}

/// What a node access check that did not pass answers: a refusal is
/// `insufficient_privilege`, a failure to decide an error of the node.
fn access_error(error: query::QueryError) -> PgWireError {
    query_error(error, "XX000")
}

/// What a request's errors answer, by the code of the first: the same codes
/// [`query_error`] gives the executor's own refusals.
fn response_error(errors: &[query::QueryResponseError]) -> PgWireError {
    use query::executor::{
        DOCUMENT_ALREADY_EXISTS_ERROR_CODE, NOT_NULL_VIOLATION_ERROR_CODE,
        PERMISSION_DENIED_ERROR_CODE, TXN_CONFLICT_ERROR_CODE, TXN_RETRY_EXHAUSTED_ERROR_CODE,
        UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE, UNKNOWN_MUTATION_COLLECTION_ERROR_CODE,
    };

    let first = errors.first();
    let code = match first.and_then(query::QueryResponseError::code) {
        Some(UNIQUE_CONSTRAINT_VIOLATION_ERROR_CODE | DOCUMENT_ALREADY_EXISTS_ERROR_CODE) => {
            "23505"
        }
        Some(NOT_NULL_VIOLATION_ERROR_CODE) => "23502",
        Some(PERMISSION_DENIED_ERROR_CODE) => "42501",
        Some(UNKNOWN_MUTATION_COLLECTION_ERROR_CODE) => "42P01",
        Some(TXN_CONFLICT_ERROR_CODE | TXN_RETRY_EXHAUSTED_ERROR_CODE) => "40001",
        None if first.is_some_and(query::QueryResponseError::is_access_refused) => "42501",
        _ => "XX000",
    };
    pg_error(code, format_errors(errors))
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

    use async_trait::async_trait;
    use query::{QueryResponse, StaticCollectionProvider};
    use regolith::sync::SegQueue;
    use storage::corekv::{OnAbort, OnCommit};

    use super::test_client::Client;
    use crate::metadata::ForeignKeyInfo;

    /// An executor that takes the callbacks a transaction registers and runs
    /// them as the database does. A commit it is asked for never returns to
    /// its caller; it lands when the test says so (`land`), or is refused
    /// (`refuse`), as a commit a worker finishes after its caller went away.
    #[derive(Default)]
    struct DetachedCommit {
        hooks: SegQueue<OnCommit>,
        aborts: SegQueue<OnAbort>,
        refuse: std::sync::atomic::AtomicBool,
        /// A commit that fails for a transaction that ended already: no abort
        /// callback runs.
        ended: std::sync::atomic::AtomicBool,
        submitted: std::sync::atomic::AtomicBool,
    }

    impl DetachedCommit {
        /// The commit becomes durable: its hooks run, in registration order.
        async fn land(&self) {
            while let Some(hook) = self.hooks.pop() {
                match hook {
                    OnCommit::OrderedAsync(hook) => hook().await.unwrap(),
                    _ => unreachable!("only asynchronous hooks are registered"),
                }
            }
        }

        /// The transaction ends without committing: its abort callbacks run.
        fn abort(&self) {
            while let Some(abort) = self.aborts.pop() {
                match abort {
                    OnAbort::Sync(callback) => callback(),
                    OnAbort::Async(_) => unreachable!("only synchronous callbacks are registered"),
                }
            }
        }
    }

    #[async_trait]
    impl QueryExecutor for DetachedCommit {
        async fn execute(&self, _request: QueryRequest) -> QueryResponse {
            QueryResponse::success(serde_json::json!({}))
        }

        async fn begin_txn(&self, _readonly: bool) -> query::Result<TransactionHandle> {
            Ok(TransactionHandle::new("txn".to_owned()))
        }

        async fn on_commit_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            callback: OnCommit,
        ) -> query::Result<()> {
            self.hooks.push(callback);
            Ok(())
        }

        async fn on_abort_in_txn(
            &self,
            _context: &defra_core::RequestContext,
            _handle: &TransactionHandle,
            callback: OnAbort,
        ) -> query::Result<()> {
            self.aborts.push(callback);
            Ok(())
        }

        async fn commit_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
            self.submitted
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if self.ended.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(query::TransactionError::execution("no such transaction").into());
            }
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                self.abort();
                return Err(query::TransactionError::execution("commit refused").into());
            }
            std::future::pending().await
        }

        async fn execute_in_txn(
            &self,
            request: QueryRequest,
            _handle: &TransactionHandle,
        ) -> QueryResponse {
            self.execute(request).await
        }

        async fn discard_txn(&self, _handle: &TransactionHandle) -> query::Result<()> {
            self.abort();
            Ok(())
        }

        /// The transaction a commit was submitted for is the worker's now:
        /// abandoning it ends nothing.
        fn abandon_txn(&self, _handle: &TransactionHandle) {
            if !self.submitted.load(std::sync::atomic::Ordering::SeqCst) {
                self.abort();
            }
        }

        fn collections_in_txn(
            &self,
            _context: defra_core::RequestContext,
            _handle: &TransactionHandle,
        ) -> query::Result<Arc<dyn CollectionProvider>> {
            Ok(Arc::new(StaticCollectionProvider::new(vec![])))
        }

        async fn schema(&self) -> query::Result<String> {
            Ok(String::new())
        }
    }

    fn a_reference() -> ForeignKeyInfo {
        ForeignKeyInfo {
            constraint_name: "posts_author".into(),
            from_table: "Posts".into(),
            from_column: "author".into(),
            to_table: "Users".into(),
            to_column: "name".into(),
            on_delete_cascade: true,
            from_collection: Some("posts".into()),
            to_collection: Some("users".into()),
        }
    }

    fn handler_over(executor: &Arc<DetachedCommit>) -> DefraQueryHandler {
        DefraQueryHandler::new(
            executor.clone(),
            Arc::new(StaticCollectionProvider::new(vec![])),
        )
    }

    fn published_references(handler: &DefraQueryHandler) -> usize {
        handler.ddl_view(&[], |record: &DdlMetadata| record.foreign_keys.len())
    }

    /// A COMMIT whose future is dropped after the commit was submitted still
    /// publishes what its block registered when the commit lands: the
    /// transaction owns the hand-over, not the future.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn a_commit_that_lands_after_its_caller_went_away_still_publishes() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let executor = Arc::new(DetachedCommit::default());
            let handler = handler_over(&executor);
            let mut client = Client::named("anonymous");
            handler.handle_begin_single(&mut client).await.unwrap();
            handler
                .stage_references(&mut client, &[a_reference()])
                .unwrap();

            {
                let mut commit = Box::pin(handler.handle_commit_single(&mut client));
                assert!(futures::poll!(commit.as_mut()).is_pending());
            }
            assert!(executor.submitted.load(std::sync::atomic::Ordering::SeqCst));
            assert_eq!(published_references(&handler), 0, "not durable yet");

            executor.land().await;
            assert_eq!(published_references(&handler), 1);
            assert!(handler.handed_over.peek(|handed| handed.is_empty()));
        })
        .unwrap();
    }

    /// A commit the database refuses leaves nothing handed over and publishes
    /// nothing, whether or not its transaction runs its abort callbacks.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn a_transaction_that_ends_without_committing_keeps_no_hand_over() {
        for (refused, ended) in [(true, false), (false, true)] {
            let edge = edge::testing::edge();
            edge.block_on(async move {
                let executor = Arc::new(DetachedCommit::default());
                executor
                    .refuse
                    .store(refused, std::sync::atomic::Ordering::SeqCst);
                executor
                    .ended
                    .store(ended, std::sync::atomic::Ordering::SeqCst);
                let handler = handler_over(&executor);
                let mut client = Client::named("anonymous");
                handler.handle_begin_single(&mut client).await.unwrap();
                handler
                    .stage_references(&mut client, &[a_reference()])
                    .unwrap();
                assert!(handler.handle_commit_single(&mut client).await.is_err());
                assert!(handler.handed_over.peek(|handed| handed.is_empty()));
                assert_eq!(published_references(&handler), 0);
            })
            .unwrap();
        }
    }
}
