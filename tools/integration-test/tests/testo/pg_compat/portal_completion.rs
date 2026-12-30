use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    prepared::send_requests, read_message, run_session, send_parse, sql, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct RepeatExecute;

impl Action for RepeatExecute {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for RepeatExecute {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Notes (body TEXT)").await?;
        let execute = (b'E', b"p\0\0\0\0\0".as_slice());
        let mut body = Vec::new();
        for (query, tags, command) in [
            (
                "INSERT INTO Notes (body) VALUES ('one')",
                b"12CnZ".as_slice(),
                b"INSERT 0 1\0".as_slice(),
            ),
            ("SELECT body FROM Notes", b"12DCnZ", b"SELECT 1\0"),
            (
                "UPDATE Notes SET body = 'one' RETURNING body",
                b"12DCnZ",
                b"UPDATE 1\0",
            ),
        ] {
            send_parse(&mut client, query).await?;
            send_requests(
                &mut client,
                &[(b'B', b"p\0\0\0\0\0\0\0\0"), execute, execute, (b'S', &[])],
            )
            .await?;
            for &tag in tags {
                let received = read_message(&mut client, &mut body).await?;
                assert_eq!(received, tag, "{query}: {body:?}");
                match tag {
                    b'C' => assert_eq!(body, command),
                    b'D' => assert_eq!(body, b"\0\x01\0\0\0\x03one"),
                    b'Z' => assert_eq!(body, b"I"),
                    _ => assert!(body.is_empty()),
                }
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.portal.completion")]
fn executing_a_finished_portal_cannot_repeat_rows_or_writes() {
    testo::action::execute::<State, RepeatExecute, RepeatExecute>(
        State::default(),
        &[ActionInstance::Sync(RepeatExecute)],
    );
}
