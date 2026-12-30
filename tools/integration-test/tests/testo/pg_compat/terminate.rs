use std::net::SocketAddr;
use std::time::Duration;

use integration_test::test_case::State;
use nuclei::io::AsyncReadExt;
use nuclei::net::TcpStream;
use nuclei::time::timeout;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct Terminate;

impl Action for Terminate {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let bytes = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(bytes, 0, "Terminate must close without a reply");
    }
}

impl Session for Terminate {
    type Output = usize;

    async fn exchange(self, mut client: TcpStream, _: SocketAddr) -> Result<usize, WireError> {
        send_requests(
            &mut client,
            &[
                (b'P', b"stmt\0SELECT 1\0\0\0"),
                (b'C', b"Sstmt\0"),
                (b'S', b""),
            ],
        )
        .await?;
        let mut body = Vec::new();
        for expected in b"13Z" {
            assert_eq!(read_message(&mut client, &mut body).await?, *expected);
        }
        assert_eq!(body, b"I");
        assert_eq!(sql(&mut client, "SELECT 1").await?.column(), ["1"]);

        // Keep the client write side open so only Terminate can cause EOF.
        send_requests(&mut client, &[(b'X', b"")]).await?;
        let bytes = timeout(Duration::from_secs(5), client.read(&mut [0]))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "no EOF after Terminate")
            })??;
        Ok(bytes)
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.terminate")]
fn terminate_closes_without_a_client_half_close() {
    testo::action::execute::<State, Terminate, Terminate>(
        State::default(),
        &[ActionInstance::Sync(Terminate)],
    );
}
