use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    prepared::send_requests, read_message, run_session, send_parse, sql, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct DescribeFields;

impl Action for DescribeFields {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for DescribeFields {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(&mut client, "CREATE TABLE Notes (body TEXT)").await?;
        let mut body = Vec::new();
        for (query, parameter, result) in [
            ("INSERT INTO Notes (body) VALUES ('one')", false, b'n'),
            ("INSERT INTO Notes (body) VALUES ($1)", true, b'n'),
            (
                "INSERT INTO Notes (body) VALUES ($1) RETURNING body",
                true,
                b'T',
            ),
            ("SELECT body FROM Notes WHERE body = $1", true, b'T'),
        ] {
            let (bind, types): (&[u8], &[u8]) = if parameter {
                (b"\0\0\0\0\0\x01\0\0\0\x03one\0\0", b"\0\x01\0\0\0\x19")
            } else {
                (b"\0\0\0\0\0\0\0\0", b"\0\0")
            };
            send_parse(&mut client, query).await?;
            send_requests(
                &mut client,
                &[(b'D', b"S\0"), (b'B', bind), (b'D', b"P\0"), (b'S', &[])],
            )
            .await?;
            for tag in [b'1', b't', result, b'2', result, b'Z'] {
                let actual = read_message(&mut client, &mut body).await?;
                assert_eq!(actual, tag, "{query}: {body:?}");
                match tag {
                    b't' => assert_eq!(body, types),
                    b'T' => {
                        let field = body.strip_prefix(b"\0\x01body\0").expect("one body field");
                        assert_eq!(field.len(), 18);
                        assert_eq!(&field[6..10], &25_u32.to_be_bytes());
                    }
                    b'Z' => assert_eq!(body, b"I"),
                    _ => assert!(body.is_empty()),
                }
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.statement.fields")]
fn parameter_types_do_not_create_result_columns() {
    testo::action::execute::<State, DescribeFields, DescribeFields>(
        State::default(),
        &[ActionInstance::Sync(DescribeFields)],
    );
}
