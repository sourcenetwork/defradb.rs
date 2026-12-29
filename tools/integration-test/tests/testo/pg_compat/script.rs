//! A scenario that is a script of statements over one session, and the
//! assertions its statements are answered with.

use std::future::Future;
use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use testo::prelude::*;

use super::{run_session, sql, QueryOutput, Response, Session, WireError};

/// A session that runs `script` on its connection and the node's HTTP address.
pub(super) struct Script<F>(pub(super) F);

impl<F, Fut> Session for Script<F>
where
    F: FnOnce(TcpStream, SocketAddr) -> Fut,
    Fut: Future<Output = Result<(), WireError>> + Send,
{
    type Output = ();

    async fn exchange(self, client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
        (self.0)(client, http).await
    }
}

/// Run `script` against a node of its own.
pub(super) fn drive<F, Fut>(state: &mut State, script: F)
where
    F: FnOnce(TcpStream, SocketAddr) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), WireError>> + Send,
{
    let edge = edge::testing::edge();
    state
        .block_on(edge.spawn(run_session(edge.clone(), Script(script))))
        .unwrap();
}

/// Run one scenario of an action enum as a test.
pub(super) fn execute<A>(action: A)
where
    A: Action<TState = State> + Clone + serde::Serialize + Sync,
{
    testo::action::execute::<State, A, A>(State::default(), &[ActionInstance::Sync(action)]);
}

/// The code of an error response.
pub(super) fn code(body: &[u8]) -> String {
    field(body, b'C')
}

/// The message of an error response.
pub(super) fn message(body: &[u8]) -> String {
    field(body, b'M')
}

fn field(body: &[u8], tag: u8) -> String {
    body.split(|&byte| byte == 0)
        .find_map(|part| part.strip_prefix(&[tag]))
        .map(|text| String::from_utf8_lossy(text).into_owned())
        .unwrap_or_default()
}

/// `query`'s result, which must have succeeded.
pub(super) async fn ok(client: &mut TcpStream, query: &str) -> QueryOutput {
    match sql(client, query).await {
        Ok(output) => output,
        Err(error) => panic!("{query}: {error}"),
    }
}

/// `query`'s rows, sorted, with a `NULL` as `~`.
pub(super) async fn rows(client: &mut TcpStream, query: &str) -> Vec<String> {
    let mut rows: Vec<String> = ok(client, query)
        .await
        .rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.unwrap_or_else(|| "~".to_owned()))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect();
    rows.sort_unstable();
    rows
}

/// `response` must be an error with SQLSTATE `code` and a message holding
/// `fragment`.
pub(super) fn refused_with(response: Response, query: &str, code: &str, fragment: &str) {
    let Err(WireError::Server(body)) = response else {
        panic!("{query}: expected {code}, got {response:?}")
    };
    assert_eq!(self::code(&body), code, "{query}: {}", message(&body));
    assert!(
        message(&body).contains(fragment),
        "{query}: {:?} does not contain {fragment:?}",
        message(&body)
    );
}

/// Run `query`, which must fail with `code` and a message holding `fragment`.
pub(super) async fn refused(client: &mut TcpStream, query: &str, code: &str, fragment: &str) {
    refused_with(sql(client, query).await, query, code, fragment);
}

/// Whether `query` fails, as a read of a table that does not exist does.
pub(super) async fn fails(client: &mut TcpStream, query: &str) -> bool {
    matches!(sql(client, query).await, Err(WireError::Server(_)))
}

/// The names of the indexes `table` has, sorted.
pub(super) async fn indexes(client: &mut TcpStream, table: &str) -> Vec<String> {
    rows(
        client,
        &format!("SELECT indexname FROM pg_catalog.pg_indexes WHERE tablename = '{table}'"),
    )
    .await
}

/// The columns and nullability of `table` the catalog reports, sorted, without
/// the document ID every collection has.
pub(super) async fn columns(client: &mut TcpStream, table: &str) -> Vec<String> {
    let query = format!(
        "SELECT column_name, is_nullable FROM information_schema.columns \
         WHERE table_name = '{table}'"
    );
    let mut columns = rows(client, &query).await;
    columns.retain(|column| !column.starts_with("_docID,"));
    columns
}
