pub(crate) mod auth;
mod cascade;
mod catalog;
mod execute;
mod protocol;
mod query_aggregate;
mod query_distinct;
mod query_join;
mod query_set_ops;

use std::sync::Arc;

use futures::Sink;
use identity::auth::{request_context, Caller};
use kovan::Atom;
use pgwire::api::results::{Response, Tag};
use pgwire::api::ClientInfo;
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::PgWireBackendMessage;
use query::{CollectionProvider, QueryExecutor, QueryRequest, TransactionHandle};
use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::Token;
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
    ddl_metadata: Atom<DdlMetadata>,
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
            ddl_metadata: Atom::new(DdlMetadata::default()),
            #[cfg(test)]
            join_visits: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            join_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    async fn execute_graphql(
        &self,
        graphql: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<query::QueryResponse> {
        Self::execute_on(self.executor.as_ref(), graphql, txn_id, caller).await
    }

    async fn execute_on(
        executor: &dyn QueryExecutor,
        graphql: &str,
        txn_id: Option<&str>,
        caller: Option<&Caller>,
    ) -> PgWireResult<query::QueryResponse> {
        let mut request = QueryRequest::new(graphql);
        if let Some(caller) = caller {
            // The statement acts as the session's caller, and only before its
            // login token's exp: the runner refuses it at dispatch after that.
            request = request
                .with_identity(Some(caller.did.clone()))
                .with_context(session_context(Some(caller)));
        }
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

        let response = self
            .execute_graphql(mutation.graphql, txn_id, caller)
            .await?;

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

        let handle = self
            .executor
            .begin_txn_as(
                &session_context(auth::session_caller(client).as_ref()),
                false,
            )
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;

        client
            .metadata_mut()
            .insert(TXN_ID_KEY.to_string(), handle.to_string());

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

        let owner = session_context(auth::session_caller(client).as_ref());
        client.metadata_mut().remove(TXN_ID_KEY);
        // The guard finalizes or abandons the handle even on failure. Report
        // errors outside the block so the next statement can start afresh.
        client.set_transaction_status(pgwire::messages::response::TransactionStatus::Idle);
        query::TransactionGuard::adopt(self.executor.as_ref(), owner, handle)
            .commit()
            .await
            .map_err(commit_error)?;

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
        client.set_transaction_status(pgwire::messages::response::TransactionStatus::Idle);
        query::TransactionGuard::adopt(self.executor.as_ref(), owner, handle)
            .discard()
            .await
            .map_err(|e| pg_error("XX000", e.to_string()))?;

        Ok(Response::TransactionEnd(Tag::new("ROLLBACK")))
    }

    /// Drops the session's open transaction, if any, without committing it:
    /// a session ending without a ROLLBACK leaves nothing registered.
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

/// Extract 'table_name'::regclass from SQL (for PK queries).
fn extract_regclass_table(sql: &str) -> Option<String> {
    use sqlparser::dialect::PostgreSqlDialect;
    use sqlparser::tokenizer::Tokenizer;
    // Only a real cast ends the operand. Comments and quoted text may
    // contain the same spelling; case folding the SQL can change its length.
    let mut tokens = Tokenizer::new(&PostgreSqlDialect {}, sql).tokenize().ok()?;
    tokens.retain(|token| !matches!(token, Token::Whitespace(_)));
    let marker = tokens.windows(2).position(|pair| {
        matches!(pair, [Token::DoubleColon, Token::Word(word)]
            if word.quote_style.is_none() && word.value.eq_ignore_ascii_case("regclass"))
    })?;
    tokens.truncate(marker);
    // Work outwards from the literal. Each closing parenthesis must wrap
    // just this operand, not a function call or a larger expression.
    let literal = tokens.iter().rposition(|token| {
        matches!(
            token,
            Token::SingleQuotedString(_)
                | Token::EscapedStringLiteral(_)
                | Token::NationalStringLiteral(_)
        )
    })?;
    let mut before = &tokens[..literal];
    let mut after = &tokens[literal + 1..];
    while let Some((token, rest)) = after.split_first() {
        match token {
            Token::DoubleColon => after = regclass_text_type(rest)?,
            Token::Word(word) if word.keyword == Keyword::AS => {
                let [prefix @ .., Token::Word(cast), Token::LParen] = before else {
                    return None;
                };
                if cast.keyword != Keyword::CAST {
                    return None;
                }
                let [Token::RParen, suffix @ ..] = regclass_text_type(rest)? else {
                    return None;
                };
                before = prefix;
                after = suffix;
            }
            Token::RParen => {
                let [prefix @ .., Token::LParen] = before else {
                    return None;
                };
                if let Some(Token::Word(word)) = prefix.last() {
                    if !matches!(
                        word.keyword,
                        Keyword::SELECT
                            | Keyword::WHERE
                            | Keyword::FROM
                            | Keyword::BETWEEN
                            | Keyword::HAVING
                            | Keyword::AND
                            | Keyword::OR
                            | Keyword::ON
                            | Keyword::NOT
                            | Keyword::THEN
                            | Keyword::WHEN
                            | Keyword::ELSE
                    ) {
                        return None;
                    }
                }
                before = prefix;
                after = rest;
            }
            _ => return None,
        }
    }
    match tokens.swap_remove(literal) {
        Token::SingleQuotedString(table)
        | Token::EscapedStringLiteral(table)
        | Token::NationalStringLiteral(table) => Some(table),
        _ => None,
    }
}

/// Consume only the supported string type, leaving any outer casts intact.
fn regclass_text_type(tokens: &[Token]) -> Option<&[Token]> {
    let word = |token: &Token, name: &str| matches!(token, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(name));
    let (tokens, qualified) = match tokens {
        [schema, Token::Period, rest @ ..] if word(schema, "pg_catalog") => (rest, true),
        _ => (tokens, false),
    };
    let (ty, rest) = tokens.split_first()?;
    if word(ty, "text") || word(ty, "name") {
        return Some(rest);
    }
    let rest = if word(ty, "varchar") || word(ty, "bpchar") {
        rest
    } else if word(ty, "character") || word(ty, "char") {
        if !qualified && rest.first().is_some_and(|t| word(t, "varying")) {
            &rest[1..]
        } else {
            rest
        }
    } else {
        return None;
    };
    match rest {
        [Token::LParen, Token::Number(n, false), Token::RParen, suffix @ ..]
            if n.parse::<u32>().is_ok_and(|n| n > 0) =>
        {
            Some(suffix)
        }
        _ => Some(rest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.pg_compat.regclass")]
    fn regclass_preserves_the_original_table_literal() {
        let growing = "İ".repeat(11);
        for name in ["Users", "École", "K", "İstanbul", &growing] {
            let sql = format!("SELECT '{name}'::ReGcLaSs");
            assert_eq!(extract_regclass_table(&sql).as_deref(), Some(name));
        }
        assert_eq!(
            extract_regclass_table("SELECT 'other', 'Kab'::ReGcLaSs").as_deref(),
            Some("Kab")
        );
        assert_eq!(
            extract_regclass_table("SELECT 'label', Users::regclass"),
            None
        );
        for sql in [
            "SELECT ('Stores')::regclass",
            "SELECT 'Stores' /* ::regclass */ ::regclass",
            "SELECT '::regclass', 'Stores'::regclass",
            "SELECT 'Stores' -- ::regclass\n ::regclass",
            "SELECT 'Stores' /* outer /* ::regclass */ end */ ::regclass",
            "SELECT 'Stores'::text::regclass",
            "SELECT 'Stores' :: text ::regclass",
            "SELECT 'Stores':: text::regclass",
            "SELECT CAST('Stores' AS text)::regclass",
            "SELECT 'Stores'::varchar::regclass",
            "SELECT 'Stores'::name::regclass",
            "SELECT 'Stores'::bpchar::regclass",
            "SELECT 'Stores'::varchar(10)::regclass",
            "SELECT 'Stores'::character varying::regclass",
            "SELECT 'Stores'::character::regclass",
            "SELECT 'Stores'::char::regclass",
            "SELECT 'Stores'::character(10)::regclass",
            "SELECT 'Stores'::char varying(10)::regclass",
            "SELECT CAST('Stores' AS char(10))::regclass",
            "SELECT CAST('Stores' AS name)::regclass",
            "SELECT CAST('Stores' AS bpchar)::regclass",
            "SELECT CAST('Stores' AS varchar(10))::regclass",
            "SELECT CAST('Stores' AS CHARACTER VARYING (10))::regclass",
            "SELECT E'Stores'::regclass",
            "SELECT N'Stores'::regclass",
            "SELECT (CAST(N'Stores' AS pg_catalog.name)::varchar(10))::regclass",
            "SELECT 'Stores'::pg_catalog.text::regclass",
            "SELECT (('Stores'::TeXt) ) ::regclass",
        ] {
            assert_eq!(
                extract_regclass_table(sql).as_deref(),
                Some("Stores"),
                "{sql}"
            );
        }
        for keyword in [
            "WHERE",
            "AND",
            "OR",
            "ON",
            "NOT",
            "THEN",
            "WHEN",
            "ELSE",
            "WHERE x IS NOT DISTINCT FROM",
            "WHERE x BETWEEN",
            "GROUP BY 1 HAVING",
        ] {
            let sql = format!("{keyword} ('Stores')::regclass = i.indrelid");
            assert_eq!(
                extract_regclass_table(&sql).as_deref(),
                Some("Stores"),
                "{sql}"
            );
        }
        for sql in [
            "SELECT Users::name::regclass",
            "SELECT foo('Stores' AS text)::regclass",
            "SELECT 'Stores'::varchar(0)::regclass",
            "SELECT 'Stores' /* ::regclass */",
            "SELECT 'Stores'::regclass_extra",
            "SELECT 'Stores'::\"regclass\"",
            "SELECT (SELECT 'Stores')::regclass",
            "SELECT DISTINCT ('Stores')::regclass",
            "SELECT ALL ('Stores')::regclass",
            "SELECT 'Stores'::pg_catalog.character varying::regclass",
            "SELECT 'Stores'::pg_catalog.char varying::regclass",
            "SELECT CAST(Users AS bpchar)::regclass",
            "SELECT CAST(Users || 'Stores' AS name)::regclass",
            "SELECT (Users || E'Stores')::varchar(10)::regclass",
            "SELECT lower(N'Stores')::character varying::regclass",
            "SELECT LOWER('Stores')::regclass",
            "SELECT custom_fn('Stores')::regclass",
            "SELECT 'Stores'::other.name::regclass",
            "SELECT 'Stores'::varchar(size)::regclass",
            "SELECT 'Stores'::varchar(1 + 9)::regclass",
            "SELECT 'Stores'::name(10)::regclass",
            "SELECT 'Stores'::integer::regclass",
        ] {
            assert_eq!(extract_regclass_table(sql), None, "{sql}");
        }
        assert_eq!(
            extract_regclass_table("SELECT 'label', (Users::text)::regclass"),
            None
        );
        assert_eq!(
            extract_regclass_table("SELECT 'O''Brien'::text::regclass").as_deref(),
            Some("O'Brien")
        );
        assert_eq!(
            extract_regclass_table("SELECT 'label', CAST(Users AS text)::regclass"),
            None
        );
        assert_eq!(
            extract_regclass_table("SELECT 'Stores'::other.text::regclass"),
            None
        );
        assert_eq!(extract_regclass_table("SELECT Users::regclass"), None);
        assert_eq!(extract_regclass_table("SELECT 'Users'"), None);
    }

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
