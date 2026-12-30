use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, read_rows, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct StatementNames;

impl Action for StatementNames {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for StatementNames {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let mut body = Vec::new();
        let replacement = b"S\0SELECT 20\0\0\0";
        let bind_s = b"\0S\0\0\0\0\0\0\0";
        send_requests(
            &mut client,
            &[
                (b'P', b"S\0SELECT 10\0\0\0"),
                (b'P', replacement),
                (b'S', &[]),
            ],
        )
        .await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert!(body.split(|b| *b == 0).any(|field| field == b"C42P05"));
        assert!(body
            .split(|b| *b == 0)
            .any(|field| field == br#"Mprepared statement "S" already exists"#));
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
        assert_eq!(body, b"I");

        send_requests(&mut client, &[(b'B', bind_s), (b'E', &[0; 5]), (b'S', &[])]).await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'2');
        assert_eq!(read_rows(&mut client).await?.column(), ["10"]);

        send_requests(
            &mut client,
            &[
                (b'C', b"SS\0"),
                (b'P', replacement),
                (b'B', bind_s),
                (b'E', &[0; 5]),
                (b'S', &[]),
            ],
        )
        .await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'3');
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'2');
        assert_eq!(read_rows(&mut client).await?.column(), ["20"]);

        send_requests(
            &mut client,
            &[
                (b'P', b"\0SELECT 20\0\0\0"),
                (b'P', b"\0SELECT 10\0\0\0"),
                (b'B', &[0; 8]),
                (b'E', &[0; 5]),
                (b'S', &[]),
            ],
        )
        .await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'2');
        assert_eq!(read_rows(&mut client).await?.column(), ["10"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.statement_names")]
fn a_named_statement_survives_a_duplicate_parse() {
    testo::action::execute::<State, StatementNames, StatementNames>(
        State::default(),
        &[ActionInstance::Sync(StatementNames)],
    );
}
