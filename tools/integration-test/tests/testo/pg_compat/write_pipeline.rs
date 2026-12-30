use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    connect, prepared::send_requests, read_message, run_session, send_parse, send_query, sql,
    Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
enum Case {
    Portal,
    Flush,
    Commit,
    Rollback,
    Error,
    SimpleError,
    Disconnect,
    Read,
}

impl Action for Case {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), Pipeline(*self, edge.clone()))))
            .unwrap();
    }
}

struct Pipeline(Case, edge::Edge);

async fn expect(client: &mut TcpStream, tag: u8, body: &[u8]) -> Result<(), WireError> {
    let mut reply = Vec::new();
    let received = read_message(client, &mut reply).await?;
    assert_eq!((received, reply.as_slice()), (tag, body));
    Ok(())
}

async fn execute(client: &mut TcpStream, statement: &str) -> Result<(), WireError> {
    send_parse(client, statement).await?;
    send_requests(client, &[(b'B', &[0; 8]), (b'E', &[0; 5])]).await?;
    expect(client, b'1', &[]).await?;
    expect(client, b'2', &[]).await
}

async fn insert(client: &mut TcpStream, value: &str) -> Result<(), WireError> {
    execute(
        client,
        &format!("INSERT INTO Notes (body) VALUES ('{value}')"),
    )
    .await?;
    expect(client, b'C', b"INSERT 0 1\0").await
}

async fn notes(client: &mut TcpStream) -> Result<Vec<String>, WireError> {
    Ok(sql(client, "SELECT body FROM Notes ORDER BY body")
        .await?
        .column())
}

impl Session for Pipeline {
    type Output = ();

    async fn exchange(
        self,
        mut writer: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let Self(case, edge) = self;
        let address = writer.get_ref().peer_addr()?;
        sql(&mut writer, "CREATE TABLE Notes (body TEXT)").await?;
        if matches!(case, Case::Commit | Case::Rollback) {
            send_query(&mut writer, "BEGIN").await?;
            expect(&mut writer, b'C', b"BEGIN\0").await?;
            expect(&mut writer, b'Z', b"T").await?;
        }
        insert(&mut writer, "first").await?;
        match case {
            Case::Portal | Case::Error | Case::SimpleError => {
                let code = if matches!(case, Case::Portal) {
                    send_requests(&mut writer, &[(b'E', b"missing\0\0\0\0\0")]).await?;
                    b"C26000"
                } else {
                    if matches!(case, Case::SimpleError) {
                        send_query(&mut writer, "SELECT (").await?;
                    } else {
                        execute(&mut writer, "SELECT (").await?;
                    }
                    b"C42601"
                };
                let mut error = Vec::new();
                assert_eq!(read_message(&mut writer, &mut error).await?, b'E');
                assert!(error.split(|&b| b == 0).any(|field| field == code));
                if !matches!(case, Case::SimpleError) {
                    send_requests(&mut writer, &[(b'S', &[])]).await?;
                }
                expect(&mut writer, b'Z', b"I").await?;
                let mut fresh = connect(&edge, address).await?;
                assert!(notes(&mut fresh).await?.is_empty());
                insert(&mut writer, "next").await?;
                send_requests(&mut writer, &[(b'S', &[])]).await?;
                expect(&mut writer, b'Z', b"I").await?;
                assert_eq!(notes(&mut fresh).await?, ["next"]);
            }
            Case::Flush => {
                insert(&mut writer, "second").await?;
                send_requests(&mut writer, &[(b'H', &[])]).await?;
                let mut observer = connect(&edge, address).await?;
                assert!(notes(&mut observer).await?.is_empty());
                send_requests(&mut writer, &[(b'S', &[])]).await?;
                expect(&mut writer, b'Z', b"I").await?;
                assert_eq!(notes(&mut observer).await?, ["first", "second"]);
            }
            Case::Commit | Case::Rollback => {
                send_requests(&mut writer, &[(b'S', &[])]).await?;
                expect(&mut writer, b'Z', b"T").await?;
                let mut observer = connect(&edge, address).await?;
                assert_eq!(notes(&mut writer).await?, ["first"]);
                assert!(notes(&mut observer).await?.is_empty());
                if matches!(case, Case::Commit) {
                    sql(&mut writer, "COMMIT").await?;
                    assert_eq!(notes(&mut observer).await?, ["first"]);
                } else {
                    sql(&mut writer, "ROLLBACK").await?;
                    assert!(notes(&mut observer).await?.is_empty());
                }
            }
            Case::Disconnect => {
                drop(writer);
                let mut fresh = connect(&edge, address).await?;
                assert!(notes(&mut fresh).await?.is_empty());
            }
            Case::Read => {
                execute(&mut writer, "SELECT body FROM Notes").await?;
                expect(&mut writer, b'D', b"\0\x01\0\0\0\x05first").await?;
                expect(&mut writer, b'C', b"SELECT 1\0").await?;
                let mut observer = connect(&edge, address).await?;
                assert!(notes(&mut observer).await?.is_empty());
                assert_eq!(notes(&mut writer).await?, ["first"]);
                assert_eq!(notes(&mut observer).await?, ["first"]);
            }
        }
        Ok(())
    }
}

fn run(case: Case) {
    testo::action::execute::<State, Case, Case>(State::default(), &[ActionInstance::Sync(case)]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn missing_portal_before_sync_rolls_back_completed_insert() {
    run(Case::Portal);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn flush_keeps_both_inserts_private_until_sync() {
    run(Case::Flush);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn explicit_transaction_survives_sync_until_commit() {
    run(Case::Commit);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn explicit_transaction_survives_sync_until_rollback() {
    run(Case::Rollback);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn a_failed_statement_discards_an_earlier_write_at_sync() {
    run(Case::Error);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn a_failed_simple_query_discards_the_group_without_sync() {
    run(Case::SimpleError);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn disconnect_before_sync_discards_the_write() {
    run(Case::Disconnect);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.pipeline")]
fn a_pipeline_reads_its_own_writes_before_sync() {
    run(Case::Read);
}
