use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, assert_server_error, prepared::send_requests, read_message, read_rows,
    run_session, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct PortalBind;

impl Action for PortalBind {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for PortalBind {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        let first = b"p\0one\0\0\0\0\0\0\0";
        let second = b"p\0two\0\0\0\0\0\0\0";
        let execute = b"p\0\0\0\0\0";
        send_requests(
            &mut client,
            &[
                (b'P', b"one\0SELECT 1\0\0\0"),
                (b'P', b"two\0SELECT 2\0\0\0"),
                (b'B', first),
                (b'B', second),
                (b'E', execute),
                (b'S', b""),
            ],
        )
        .await?;
        let mut body = Vec::new();
        for expected in b"112EZ" {
            assert_eq!(
                read_message(&mut client, &mut body).await?,
                *expected,
                "{body:?}"
            );
            match expected {
                b'E' => {
                    assert_server_error(&body, "42P03", r#"portal "p" already exists"#, "Bind p")
                }
                b'Z' => assert_eq!(body, b"I"),
                _ => {}
            }
        }

        // A client can use pgwire's default marker as an ordinary name.
        // An error must echo that name, not the internal portal store key.
        send_requests(
            &mut client,
            &[
                (b'B', b"POSTGRESQL_DEFAULT_NAME\0one\0\0\0\0\0\0\0"),
                (b'B', b"POSTGRESQL_DEFAULT_NAME\0two\0\0\0\0\0\0\0"),
                (b'S', b""),
            ],
        )
        .await?;
        assert_error(
            read_rows(&mut client).await,
            "Bind POSTGRESQL_DEFAULT_NAME",
            "42P03",
            r#"portal "POSTGRESQL_DEFAULT_NAME" already exists"#,
        );

        // Sync releases the old binding and an explicit Close permits reuse within a group.
        send_requests(
            &mut client,
            &[
                (b'B', first),
                (b'C', b"Pp\0"),
                (b'B', second),
                (b'E', execute),
                (b'S', b""),
            ],
        )
        .await?;
        assert_eq!(read_rows(&mut client).await?.column(), ["2"]);

        // The unnamed destination, unlike a named portal, is replaceable.
        send_requests(
            &mut client,
            &[
                (b'B', &first[1..]),
                (b'B', &second[1..]),
                (b'E', &execute[1..]),
                (b'S', b""),
            ],
        )
        .await?;
        assert_eq!(read_rows(&mut client).await?.column(), ["2"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.portal.bind")]
fn named_portals_require_close_before_reuse() {
    testo::action::execute::<State, PortalBind, PortalBind>(
        State::default(),
        &[ActionInstance::Sync(PortalBind)],
    );
}
