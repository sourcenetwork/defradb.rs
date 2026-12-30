use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    prepared::send_requests, read_message, read_rows, run_session, send_query, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct SimpleQueryReset;

impl Action for SimpleQueryReset {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for SimpleQueryReset {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let mut body = Vec::new();
        send_requests(&mut client, &[(b'P', b"S\0SELECT 10\0\0\0"), (b'S', &[])]).await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
        for (query, expected) in [("SELECT 1", b'T'), ("", b'I'), ("SELECT (", b'E')] {
            send_requests(&mut client, &[(b'P', b"\0SELECT 20\0\0\0"), (b'S', &[])]).await?;
            assert_eq!(read_message(&mut client, &mut body).await?, b'1');
            assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
            send_query(&mut client, query).await?;
            assert_eq!(read_message(&mut client, &mut body).await?, expected);
            read_rows(&mut client).await?;

            send_requests(&mut client, &[(b'B', &[0; 8]), (b'S', &[])]).await?;
            assert_eq!(
                read_message(&mut client, &mut body).await?,
                b'E',
                "after {query:?}"
            );
            assert!(body.split(|b| *b == 0).any(|field| field == b"C26000"));
            assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
            assert_eq!(body, b"I");

            send_requests(
                &mut client,
                &[(b'B', b"\0S\0\0\0\0\0\0\0"), (b'E', &[0; 5]), (b'S', &[])],
            )
            .await?;
            assert_eq!(read_message(&mut client, &mut body).await?, b'2');
            assert_eq!(read_rows(&mut client).await?.column(), ["10"]);
            send_requests(
                &mut client,
                &[
                    (b'P', b"\0SELECT 30\0\0\0"),
                    (b'B', &[0; 8]),
                    (b'E', &[0; 5]),
                    (b'S', &[]),
                ],
            )
            .await?;
            assert_eq!(read_message(&mut client, &mut body).await?, b'1');
            assert_eq!(read_message(&mut client, &mut body).await?, b'2');
            assert_eq!(read_rows(&mut client).await?.column(), ["30"]);
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.simple_query_reset")]
fn a_simple_query_discards_only_the_unnamed_statement() {
    testo::action::execute::<State, SimpleQueryReset, SimpleQueryReset>(
        State::default(),
        &[ActionInstance::Sync(SimpleQueryReset)],
    );
}
