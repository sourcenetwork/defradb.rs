use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, prepared::send_requests, read_rows, run_session, send_describe, sql, Session,
    WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Projections;

impl Action for Projections {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Projections {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Places (city TEXT, country TEXT, code INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Places (city, country, code) VALUES \
            ('Oslo', 'Norway', 47), ('Vienna', 'Austria', 43)",
        )
        .await?;
        let collision = sql(
            &mut client,
            "SELECT city AS country FROM Places WHERE code = 47",
        )
        .await?;
        assert_eq!(collision.fields, [("country".into(), 25)]);
        assert_eq!(collision.column(), ["Oslo"]);
        let plain = sql(
            &mut client,
            "SELECT city, country FROM Places WHERE code = 47",
        )
        .await?;
        assert_eq!(plain.fields, [("city".into(), 25), ("country".into(), 25)]);
        assert_eq!(plain.rows, [[Some("Oslo".into()), Some("Norway".into())]]);
        for (query, expected) in [
            (
                "SELECT city AS country FROM Places ORDER BY country",
                ["Oslo", "Vienna"],
            ),
            (
                "SELECT city AS country FROM Places ORDER BY Places.country",
                ["Vienna", "Oslo"],
            ),
            (
                "SELECT DISTINCT city AS location FROM Places ORDER BY location",
                ["Oslo", "Vienna"],
            ),
        ] {
            assert_eq!(sql(&mut client, query).await?.column(), expected, "{query}");
        }
        let ambiguous =
            "SELECT city AS location, country AS location FROM Places ORDER BY location";
        assert_error(
            sql(&mut client, ambiguous).await,
            ambiguous,
            "42601",
            "unsupported SQL: ambiguous ORDER BY column: location",
        );

        let query = "SELECT p.city AS country, p.code AS city, p.city AS \"Place name\" FROM Places p WHERE country = $1";
        let fields = [
            ("country".into(), 25),
            ("city".into(), 20),
            ("Place name".into(), 25),
        ];
        send_describe(&mut client, query).await?;
        assert_eq!(read_rows(&mut client).await?.fields, fields);
        for (country, found) in [(b"Norway", true), (b"France", false)] {
            let mut bind = b"\0\0\0\0\0\x01\0\0\0\x06".to_vec();
            bind.extend_from_slice(country);
            bind.extend_from_slice(b"\0\0");
            send_requests(
                &mut client,
                &[
                    (b'B', &bind),
                    (b'D', b"P\0"),
                    (b'E', b"\0\0\0\0\0"),
                    (b'S', b""),
                ],
            )
            .await?;
            let reply = read_rows(&mut client).await?;
            assert_eq!(reply.fields, fields);
            if found {
                assert_eq!(
                    reply.rows,
                    [[Some("Oslo".into()), Some("47".into()), Some("Oslo".into())]]
                );
            } else {
                assert!(reply.rows.is_empty());
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.projection_sources")]
fn aliases_label_values_without_rebinding_the_source() {
    testo::action::execute::<State, Projections, Projections>(
        State::default(),
        &[ActionInstance::Sync(Projections)],
    );
}
