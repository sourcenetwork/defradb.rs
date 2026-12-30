use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::prepared::send_requests;
use super::{read_message, run_session, send_parse, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct StatementClose;

impl Action for StatementClose {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

const S: &[u8] = b"s\0SELECT code FROM Items ORDER BY code\0\0\0";
const T: &[u8] = b"t\0SELECT code FROM Items ORDER BY code\0\0\0";

async fn replies(client: &mut TcpStream, tags: &[u8]) -> Result<(), WireError> {
    let mut body = Vec::new();
    for &expected in tags {
        let tag = read_message(client, &mut body).await?;
        if tag == b'E' && expected != b'E' {
            return Err(WireError::Server(body));
        }
        assert_eq!(tag, expected, "{body:?}");
        if tag == b'E' {
            assert!(
                body.split(|&b| b == 0)
                    .any(|f| f.starts_with(b"MPortal not found for name:")),
                "{body:?}"
            );
        }
    }
    Ok(())
}

impl Session for StatementClose {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Items (code TEXT)").await?;
        sql(&mut client, "INSERT INTO Items (code) VALUES ('B'), ('A')").await?;
        send_requests(&mut client, &[(b'P', T), (b'S', b"")]).await?;
        replies(&mut client, b"1Z").await?;
        // A missing portal forces recovery at Sync. Check each dependent
        // in a fresh exchange, with its unrelated sibling resumed first.
        for probe in [
            (b'D', b"Pa\0".as_slice()),
            (b'E', b"b\0\0\0\0\0"),
            (b'D', b"P\0"),
        ] {
            send_requests(
                &mut client,
                &[
                    (b'P', S),
                    (b'B', b"a\0s\0\0\0\0\0\0\0"),
                    (b'B', b"b\0s\0\0\0\0\0\0\0"),
                    (b'B', b"\0s\0\0\0\0\0\0\0"),
                    (b'B', b"x\0t\0\0\0\0\0\0\0"),
                    (b'E', b"x\0\0\0\0\x01"),
                    (b'C', b"Ss\0"),
                    (b'C', b"Ss\0"),
                    (b'D', b"Px\0"),
                    (b'E', b"x\0\0\0\0\0"),
                    probe,
                    (b'S', b""),
                ],
            )
            .await?;
            replies(&mut client, b"12222Ds33T").await?;
            let mut body = Vec::new();
            assert_eq!(read_message(&mut client, &mut body).await?, b'D');
            assert_eq!(body, b"\0\x01\0\0\0\x01B");
            replies(&mut client, b"CEZ").await?;
        }
        // Replacing the unnamed statement leaves the old portal attached
        // to the original preparation, not to its name's new occupant.
        send_parse(&mut client, "SELECT code FROM Items").await?;
        send_requests(&mut client, &[(b'B', b"old\0\0\0\0\0\0\0\0")]).await?;
        send_parse(&mut client, "SELECT code FROM Items").await?;
        send_requests(
            &mut client,
            &[
                (b'B', b"new\0\0\0\0\0\0\0\0"),
                (b'C', b"S\0"),
                (b'D', b"Pold\0"),
                (b'D', b"Pnew\0"),
                (b'S', b""),
            ],
        )
        .await?;
        replies(&mut client, b"12123TEZ").await?;

        // Close a single portal, reuse its name, and replace the unnamed
        // binding. Neither replacement belongs to s when that statement closes.
        send_requests(
            &mut client,
            &[
                (b'P', S),
                (b'B', b"a\0s\0\0\0\0\0\0\0"),
                (b'B', b"b\0s\0\0\0\0\0\0\0"),
                (b'C', b"Pa\0"),
                (b'D', b"Pb\0"),
                (b'B', b"\0s\0\0\0\0\0\0\0"),
                (b'B', b"\0t\0\0\0\0\0\0\0"),
                (b'B', b"a\0t\0\0\0\0\0\0\0"),
                (b'C', b"Ss\0"),
                (b'D', b"P\0"),
                (b'D', b"Pa\0"),
                (b'S', b""),
            ],
        )
        .await?;
        replies(&mut client, b"1223T2223TTZ").await?;
        release_capacity(&mut client).await
    }
}

async fn release_capacity(client: &mut TcpStream) -> Result<(), WireError> {
    send_requests(client, &[(b'P', S)]).await?;
    // Fill every named paging slot. No Sync may clear the counters for us.
    for i in 0..128 {
        let bind = format!("p{i}\0s\0\0\0\0\0\0\0");
        let execute = format!("p{i}\0\0\0\0\x01");
        send_requests(
            client,
            &[(b'B', bind.as_bytes()), (b'E', execute.as_bytes())],
        )
        .await?;
    }
    send_requests(
        client,
        &[
            (b'C', b"Ss\0"),
            (b'B', b"x\0t\0\0\0\0\0\0\0"),
            (b'E', b"x\0\0\0\0\x01"),
            (b'S', b""),
        ],
    )
    .await?;
    replies(client, b"1").await?;
    for _ in 0..128 {
        replies(client, b"2Ds").await?;
    }
    replies(client, b"32DsZ").await
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.portal.statement_close")]
fn closing_a_statement_retires_only_its_own_portals() {
    testo::action::execute::<State, StatementClose, StatementClose>(
        State::default(),
        &[ActionInstance::Sync(StatementClose)],
    );
}
