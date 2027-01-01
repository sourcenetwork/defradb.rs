use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_server_error, prepared::send_requests, read_rows, run_session, Session, WireError,
};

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
        // Both lookup paths must undo the key translation, even for an empty wire name.
        for name in ["", "POSTGRESQL_DEFAULT_NAME", "ordinary"] {
            let bind = format!("{name}\0one\0\0\0\0\0\0\0");
            let target = format!("P{name}\0");
            let execute = format!("{name}\0\0\0\0\0");
            for lookup in [(b'D', target.as_bytes()), (b'E', execute.as_bytes())] {
                send_requests(
                    &mut client,
                    &[
                        (b'B', bind.as_bytes()),
                        (b'C', target.as_bytes()),
                        lookup,
                        (b'S', b""),
                    ],
                )
                .await?;
                let Err(WireError::Server(body)) = read_rows(&mut client).await else {
                    panic!("expected a missing portal after closing {name:?}");
                };
                assert_server_error(
                    &body,
                    "26000",
                    &format!("Portal not found for name: {name}"),
                    name,
                );
            }
        }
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
