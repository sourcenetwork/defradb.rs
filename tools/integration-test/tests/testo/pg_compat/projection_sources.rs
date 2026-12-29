use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, assert_server_error, prepared::send_requests, read_message, read_rows,
    run_session, send_describe, sql, Session, WireError,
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
        let repeated = sql(
            &mut client,
            "SELECT city AS location, city AS location FROM Places ORDER BY location DESC",
        )
        .await?;
        let locations = [("location".into(), 25), ("location".into(), 25)];
        assert_eq!(repeated.fields, locations);
        assert_eq!(
            repeated.rows,
            [
                [Some("Vienna".into()), Some("Vienna".into())],
                [Some("Oslo".into()), Some("Oslo".into())],
            ]
        );

        let ambiguous =
            "SELECT city AS location, country AS location FROM Places ORDER BY location";
        let message = "unsupported SQL: ambiguous ORDER BY column: location";
        assert_error(
            sql(&mut client, ambiguous).await,
            ambiguous,
            "42601",
            message,
        );
        send_describe(&mut client, ambiguous).await?;
        let description = read_rows(&mut client).await?;
        assert_eq!(description.fields, locations);
        assert!(description.rows.is_empty());
        send_requests(
            &mut client,
            &[(b'B', &[0; 8]), (b'E', &[0; 5]), (b'S', &[])],
        )
        .await?;
        let mut body = Vec::new();
        assert_eq!(read_message(&mut client, &mut body).await?, b'2');
        assert_eq!(read_message(&mut client, &mut body).await?, b'E');
        assert_server_error(&body, "42601", message, ambiguous);
        assert_eq!(read_message(&mut client, &mut body).await?, b'Z');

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
