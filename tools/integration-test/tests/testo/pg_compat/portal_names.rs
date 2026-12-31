use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared::send_requests, read_rows, run_session, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
struct PortalNames;

impl Action for PortalNames {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for PortalNames {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        send_requests(
            &mut client,
            &[
                (b'P', b"one\0SELECT 1 AS first_value\0\0\0"),
                (b'P', b"two\0SELECT 2 AS second_value\0\0\0"),
                (b'S', b""),
            ],
        )
        .await?;
        read_rows(&mut client).await?;

        for name in ["POSTGRESQL_DEFAULT_NAME", "ordinary"] {
            let named = format!("{name}\0one\0\0\0\0\0\0\0");
            let unnamed = b"\0two\0\0\0\0\0\0\0";
            for (first, second) in [
                (named.as_bytes(), unnamed.as_slice()),
                (unnamed.as_slice(), named.as_bytes()),
            ] {
                for (closed, kept, field, value) in [
                    (name, "", "second_value", "2"),
                    ("", name, "first_value", "1"),
                ] {
                    send_requests(
                        &mut client,
                        &[
                            (b'B', first),
                            (b'B', second),
                            (b'C', format!("P{closed}\0").as_bytes()),
                            (b'D', format!("P{kept}\0").as_bytes()),
                            (b'E', format!("{kept}\0\0\0\0\0").as_bytes()),
                            (b'S', b""),
                        ],
                    )
                    .await?;
                    let output = read_rows(&mut client).await?;
                    assert_eq!(output.fields[0].0, field, "keeping {kept:?}");
                    assert_eq!(output.column(), [value], "keeping {kept:?}");
                }
            }
        }
        // A lookup after Close must identify the client's name, not the private key.
        send_requests(
            &mut client,
            &[
                (b'B', b"POSTGRESQL_DEFAULT_NAME\0one\0\0\0\0\0\0\0"),
                (b'C', b"PPOSTGRESQL_DEFAULT_NAME\0"),
                (b'D', b"PPOSTGRESQL_DEFAULT_NAME\0"),
                (b'S', b""),
            ],
        )
        .await?;
        let Err(WireError::Server(body)) = read_rows(&mut client).await else {
            panic!("expected a missing portal after Close");
        };
        assert!(body
            .split(|byte| *byte == 0)
            .any(|field| field.starts_with(b"M") && field.ends_with(b"POSTGRESQL_DEFAULT_NAME")));
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.portal.names")]
fn named_and_unnamed_portals_are_independent() {
    testo::action::execute::<State, PortalNames, PortalNames>(
        State::default(),
        &[ActionInstance::Sync(PortalNames)],
    );
}
