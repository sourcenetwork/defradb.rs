use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct MissingPortal;

impl Action for MissingPortal {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for MissingPortal {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        send_requests(
            &mut client,
            &[
                (b'P', b"stmt\0SELECT 1\0\0\0"),
                (b'D', b"Smissing\0"),
                (b'S', b""),
                (b'D', b"Pmissing\0"),
                (b'S', b""),
                (b'B', b"cursor\0stmt\0\0\0\0\0\0\0"),
                (b'C', b"Pcursor\0"),
                (b'E', b"cursor\0\0\0\0\0"),
                (b'S', b""),
                (b'D', b"Sstmt\0"),
                (b'S', b""),
            ],
        )
        .await?;

        let mut body = Vec::new();
        for (complete, code) in [
            (b"1".as_slice(), b"C26000"),
            (b"", b"C34000"),
            (b"23", b"C34000"),
        ] {
            for &tag in complete {
                assert_eq!(read_message(&mut client, &mut body).await?, tag);
            }
            assert_eq!(read_message(&mut client, &mut body).await?, b'E');
            assert!(
                body.split(|&b| b == 0).any(|field| field == code),
                "{body:?}"
            );
            assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
            assert_eq!(body, b"I");
        }
        assert_eq!(read_message(&mut client, &mut body).await?, b't');
        assert_eq!(body, [0, 0]);
        assert_eq!(read_message(&mut client, &mut body).await?, b'T');
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
        assert_eq!(body, b"I");
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.missing_portal")]
fn missing_portals_and_statements_have_distinct_codes() {
    testo::action::execute::<State, MissingPortal, MissingPortal>(
        State::default(),
        &[ActionInstance::Sync(MissingPortal)],
    );
}
