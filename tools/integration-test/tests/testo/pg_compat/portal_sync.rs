use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    prepared::send_requests, read_message, run_session, send_parse, sql, write_pipeline::expect,
    Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
enum Portal {
    Resume,
    Close,
    Commit,
    Rollback,
    Implicit,
}

impl Action for Portal {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

const ALL: (u8, &[u8]) = (b'E', b"p\0\0\0\0\0");
const SYNC: (u8, &[u8]) = (b'S', &[]);

async fn suspend(
    client: &mut TcpStream,
    query: &str,
    first: &[u8],
    status: &[u8],
) -> Result<(), WireError> {
    send_parse(client, query).await?;
    send_requests(
        client,
        &[(b'B', b"p\0\0\0\0\0\0\0\0"), (b'E', b"p\0\0\0\0\x01"), SYNC],
    )
    .await?;
    expect(client, b'1', &[]).await?;
    expect(client, b'2', &[]).await?;
    expect(client, b'D', first).await?;
    expect(client, b's', &[]).await?;
    expect(client, b'Z', status).await
}

impl Session for Portal {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Notes (body TEXT)").await?;
        sql(
            &mut client,
            "INSERT INTO Notes (body) VALUES ('10'), ('20')",
        )
        .await?;
        let implicit = matches!(self, Self::Implicit);
        if !implicit {
            sql(&mut client, "BEGIN").await?;
        }
        suspend(
            &mut client,
            "SELECT body FROM Notes ORDER BY body",
            b"\0\x01\0\0\0\x0210",
            if implicit { b"I" } else { b"T" },
        )
        .await?;
        match self {
            Self::Resume => {
                send_requests(&mut client, &[ALL, (b'C', b"Pp\0"), SYNC]).await?;
                expect(&mut client, b'D', b"\0\x01\0\0\0\x0220").await?;
                expect(&mut client, b'C', b"SELECT 1\0").await?;
                expect(&mut client, b'3', &[]).await?;
                expect(&mut client, b'Z', b"T").await?;
                // A fresh binding of the same name starts a new row count.
                let row = b"\0\x01\0\0\0\x01x";
                suspend(
                    &mut client,
                    "UPDATE Notes SET body = 'x' RETURNING body",
                    row,
                    b"T",
                )
                .await?;
                send_requests(&mut client, &[ALL, SYNC]).await?;
                expect(&mut client, b'D', row).await?;
                expect(&mut client, b'C', b"UPDATE 2\0").await?;
                expect(&mut client, b'Z', b"T").await?;
                sql(&mut client, "ROLLBACK").await?;
                return Ok(());
            }
            Self::Close => {
                send_requests(&mut client, &[(b'C', b"Pp\0")]).await?;
                expect(&mut client, b'3', &[]).await?;
            }
            Self::Commit => {
                sql(&mut client, "COMMIT").await?;
            }
            Self::Rollback => {
                sql(&mut client, "ROLLBACK").await?;
            }
            Self::Implicit => {}
        }
        // Execute before the next Sync. A stale row must not precede the error.
        send_requests(&mut client, &[ALL, SYNC]).await?;
        let mut body = Vec::new();
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert!(
            body.split(|&b| b == 0)
                .any(|f| f == b"MPortal not found for name: p"),
            "{body:?}"
        );
        if matches!(self, Self::Close) {
            expect(&mut client, b'Z', b"E").await?;
            sql(&mut client, "ROLLBACK").await?;
        } else {
            expect(&mut client, b'Z', b"I").await?;
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.portal_sync")]
fn sync_preserves_the_next_row_and_the_returning_count() {
    testo::action::execute::<State, Portal, Portal>(
        State::default(),
        &[ActionInstance::Sync(Portal::Resume)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.transaction.portal_sync")]
fn close_and_transaction_end_release_suspended_portals() {
    for case in [
        Portal::Close,
        Portal::Commit,
        Portal::Rollback,
        Portal::Implicit,
    ] {
        testo::action::execute::<State, Portal, Portal>(
            State::default(),
            &[ActionInstance::Sync(case)],
        );
    }
}
