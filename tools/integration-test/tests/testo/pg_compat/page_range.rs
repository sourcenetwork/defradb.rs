use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct PageRange;

impl Action for PageRange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.page_range")]
fn page_overflow_never_becomes_an_open_window() {
    testo::action::execute::<State, PageRange, PageRange>(
        State::default(),
        &[ActionInstance::Sync(PageRange)],
    );
}

impl Session for PageRange {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for statement in [
            "CREATE TABLE Items (code TEXT)",
            "CREATE TABLE Matches (code TEXT)",
            "INSERT INTO Items (code) VALUES ('a')",
            "INSERT INTO Matches (code) VALUES ('a')",
        ] {
            sql(&mut client, statement).await?;
        }
        let message = "LIMIT/OFFSET value is out of range for bigint";
        for select in [
            "SELECT code FROM Items",
            "SELECT i.code FROM Items i JOIN Matches m ON i.code = m.code",
        ] {
            for clause in ["LIMIT", "OFFSET"] {
                for value in ["9223372036854775808", "18446744073709551616"] {
                    let query = format!("{select} {clause} {value}");
                    assert_error(sql(&mut client, &query).await, &query, "22003", message);
                    let prepared = format!("{select} {clause} $1");
                    super::send_parse(&mut client, &prepared).await?;
                    let mut bind = vec![0, 0, 0, 0, 0, 1];
                    bind.extend_from_slice(&(value.len() as i32).to_be_bytes());
                    bind.extend_from_slice(value.as_bytes());
                    bind.extend_from_slice(&[0, 0]);
                    super::prepared::send_requests(
                        &mut client,
                        &[(b'B', &bind), (b'E', &[0; 5]), (b'S', &[])],
                    )
                    .await?;
                    assert_error(
                        super::read_rows(&mut client).await,
                        &prepared,
                        "22003",
                        message,
                    );
                }
            }
            for (page, expected) in [
                ("OFFSET 0", &["a"][..]),
                ("OFFSET 1", &[]),
                ("LIMIT 0", &[]),
                ("LIMIT NULL OFFSET NULL", &["a"]),
            ] {
                let query = format!("{select} {page}");
                assert_eq!(
                    sql(&mut client, &query).await?.column(),
                    expected,
                    "{query}"
                );
            }
        }
        Ok(())
    }
}
