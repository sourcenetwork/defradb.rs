use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::io::AsyncReadExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct FrameLengths;

impl Action for FrameLengths {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for FrameLengths {
    type Output = ();

    async fn exchange(self, mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
        // Sync has no body. Even an empty query needs its string terminator.
        send_requests(&mut client, &[(b'S', b""), (b'Q', b"\0")]).await?;
        let mut body = Vec::new();
        for expected in b"ZIZ" {
            assert_eq!(read_message(&mut client, &mut body).await?, *expected);
        }
        send_requests(&mut client, &[(b'Q', b"")]).await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        for field in ["SFATAL", "C08P01", "Minvalid frontend message length"] {
            assert!(body.split(|&b| b == 0).any(|part| part == field.as_bytes()));
        }
        assert_eq!(client.read(&mut [0]).await?, 0);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pgwire.frame.length")]
fn frontend_lengths_cover_the_required_fields() {
    testo::action::execute::<State, FrameLengths, FrameLengths>(
        State::default(),
        &[ActionInstance::Sync(FrameLengths)],
    );
}
