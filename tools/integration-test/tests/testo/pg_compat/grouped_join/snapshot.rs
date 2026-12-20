use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::super::{
    assert_error, read_rows, run_session, send_describe, send_parse, sql, QueryOutput, Response,
    Session, WireError,
};

const JOIN: &str = r#"SELECT u.name FROM Users u JOIN Users v ON u."_docID" = v."_docID""#;

#[derive(Clone, Copy, Debug, Serialize)]
struct Snapshot;

impl Action for Snapshot {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let http = net::http::Client::new(edge.clone());
        let run = run_session(edge.clone(), SnapshotSession { http });
        let (statement, portal, execution, refusals) = state.block_on(edge.spawn(run)).unwrap();
        for description in [statement, portal] {
            assert_eq!(description.fields, [("name".to_owned(), 25)]);
        }
        assert_eq!(execution.rows, [[Some("Ada".to_owned())]]);
        for refusal in refusals {
            assert_error(refusal, JOIN, "42703", r#"column "u.name" does not exist"#);
        }
    }
}

struct SnapshotSession {
    http: net::http::Client,
}

impl Session for SnapshotSession {
    type Output = (QueryOutput, QueryOutput, QueryOutput, [Response; 3]);

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let collections = format!("http://{addr}/api/v0/collections");
        sql(&mut client, "CREATE TABLE Users (name TEXT)").await?;
        sql(&mut client, "INSERT INTO Users (name) VALUES ('Ada')").await?;
        sql(&mut client, "BEGIN").await?;

        // HTTP commits independently of the PG transaction. The collection must
        // be empty to delete it; the original row should survive in the snapshot.
        for request in [
            self.http.delete(format!("{collections}/Users/truncate")),
            self.http.delete(format!("{collections}?name=Users")),
            self.http
                .post(collections)
                .body("type Users { fullName: String }"),
        ] {
            let response = request.send().await.unwrap();
            assert!(
                response.status().is_success(),
                "schema replacement failed: {}",
                response.text().await.unwrap()
            );
        }

        let statement = describe_statement(&mut client).await?;
        let portal = bound_query(&mut client, DESCRIBE_PORTAL).await?;
        let execution = bound_query(&mut client, EXECUTE).await?;
        sql(&mut client, "ROLLBACK").await?;
        let refusals = [
            describe_statement(&mut client).await,
            bound_query(&mut client, DESCRIBE_PORTAL).await,
            bound_query(&mut client, EXECUTE).await,
        ];
        Ok((statement, portal, execution, refusals))
    }
}

async fn describe_statement(client: &mut TcpStream) -> Response {
    send_describe(client, JOIN).await?;
    read_rows(client).await
}

const DESCRIBE_PORTAL: &[u8] = b"D\0\0\0\x06P\0";
const EXECUTE: &[u8] = b"E\0\0\0\x09\0\0\0\0\0";

async fn bound_query(client: &mut TcpStream, operation: &[u8]) -> Response {
    send_parse(client, JOIN).await?;
    // Bind the unnamed portal with no parameters and default text formats.
    client.write_all(b"B\0\0\0\x0c\0\0\0\0\0\0\0\0").await?;
    client.write_all(operation).await?;
    client.write_all(b"S\0\0\0\x04").await?;
    read_rows(client).await
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn a_join_binds_the_schema_visible_at_begin() {
    testo::action::execute::<State, Snapshot, Snapshot>(
        State::default(),
        &[ActionInstance::Sync(Snapshot)],
    );
}
