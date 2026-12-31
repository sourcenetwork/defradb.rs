use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_message, read_rows, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct ParameterOid;

impl Action for ParameterOid {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for ParameterOid {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let mut body = Vec::new();
        let mut invalid = b"bad\0SELECT $1\0\0\x01".to_vec();
        invalid.extend_from_slice(&99_999u32.to_be_bytes());
        send_requests(
            &mut client,
            &[
                (b'P', b"int\0SELECT $1\0\0\x01\0\0\0\x17"),
                (b'P', b"infer\0SELECT $1\0\0\x01\0\0\0\0"),
                (b'P', &invalid),
                (b'S', &[]),
            ],
        )
        .await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'1');
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert!(body.split(|b| *b == 0).any(|field| field == b"C42704"));
        assert!(body
            .split(|b| *b == 0)
            .any(|field| field == b"Mtype with OID 99999 does not exist"));
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');

        send_requests(&mut client, &[(b'D', b"Sbad\0"), (b'S', &[])]).await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert!(body.split(|b| *b == 0).any(|field| field == b"C26000"));
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');

        let mut later = b"later\0SELECT $1, $2\0\0\x02\0\0\0\x17".to_vec();
        later.extend_from_slice(&99_999u32.to_be_bytes());
        send_requests(&mut client, &[(b'P', &later), (b'S', &[])]).await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert!(body.split(|b| *b == 0).any(|field| field == b"C42704"));
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');

        send_requests(
            &mut client,
            &[
                (b'B', b"\0int\0\0\0\0\x01\0\0\0\x017\0\0"),
                (b'E', &[0; 5]),
                (b'S', &[]),
            ],
        )
        .await?;
        assert_eq!(read_message(&mut client, &mut body).await?, b'2');
        assert_eq!(read_rows(&mut client).await?.column(), ["7"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.parameter_oid")]
fn parse_distinguishes_unknown_and_unspecified_parameter_types() {
    testo::action::execute::<State, ParameterOid, ParameterOid>(
        State::default(),
        &[ActionInstance::Sync(ParameterOid)],
    );
}
