use std::net::SocketAddr;
use std::time::Duration;

use integration_test::test_case::State;
use nuclei::io::{AsyncReadExt, AsyncWriteExt};
use nuclei::net::TcpStream;
use nuclei::time::timeout;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum FrameLengths {
    Minimum,
    Startup,
    Maximum,
}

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
        if matches!(self, Self::Maximum) {
            // A typed length excludes the tag. The same length without a tag fits.
            let limit = 16_u32 * 1024 * 1024;
            let mut startup = TcpStream::connect(client.peer_addr()?).await?;
            startup.write_all(&(limit + 1).to_be_bytes()).await?;
            client.write_all(b"Q").await?;
            client.write_all(&limit.to_be_bytes()).await?;
            for stream in [&mut startup, &mut client] {
                let mut body = Vec::new();
                assert_eq!(read_message(stream, &mut body).await?, b'E');
                for field in ["SFATAL", "C08P01"] {
                    assert!(body.split(|&b| b == 0).any(|part| part == field.as_bytes()));
                }
                assert_eq!(stream.read(&mut [0]).await?, 0);
            }
            return Ok(());
        }
        if matches!(self, Self::Startup) {
            // A startup, SSLRequest or cancel packet needs its length word and
            // an eight-byte total. The refusal comes with the length word, not
            // at the 60 second startup deadline.
            let mut startup = TcpStream::connect(client.peer_addr()?).await?;
            startup.write_all(&7_u32.to_be_bytes()).await?;
            let mut body = Vec::new();
            let kind = timeout(
                Duration::from_secs(5),
                read_message(&mut startup, &mut body),
            )
            .await
            .expect("a short startup is refused before the startup deadline")?;
            assert_eq!(kind, b'E');
            for field in ["SFATAL", "C08P01", "Minvalid frontend message length"] {
                assert!(body.split(|&b| b == 0).any(|part| part == field.as_bytes()));
            }
            assert_eq!(startup.read(&mut [0]).await?, 0);
            return Ok(());
        }
        // Sync has no body. Even an empty query needs its string terminator.
        send_requests(&mut client, &[(b'S', b""), (b'Q', b"\0")]).await?;
        let mut body = Vec::new();
        for expected in b"ZIZ" {
            assert_eq!(read_message(&mut client, &mut body).await?, *expected);
        }
        // The Sync pipelined behind the short Query is not counted toward it.
        client
            .write_all(&[b'Q', 0, 0, 0, 4, b'S', 0, 0, 0, 4])
            .await?;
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
        &[ActionInstance::Sync(FrameLengths::Minimum)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pgwire.frame.length")]
fn a_short_startup_is_refused_before_the_startup_deadline() {
    testo::action::execute::<State, FrameLengths, FrameLengths>(
        State::default(),
        &[ActionInstance::Sync(FrameLengths::Startup)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pgwire.frame.budget")]
fn oversized_headers_are_refused_without_waiting_for_the_body() {
    testo::action::execute::<State, FrameLengths, FrameLengths>(
        State::default(),
        &[ActionInstance::Sync(FrameLengths::Maximum)],
    );
}
