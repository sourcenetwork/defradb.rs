use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, assert_server_error, prepared::send_requests, read_message, read_rows,
    run_session, send_describe, sql, QueryOutput, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
enum Projections {
    Aliases,
    Set,
    GroupBy,
}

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
        match self {
            Self::Set => return check_sets(&mut client).await,
            Self::GroupBy => return check_group_by(&mut client).await,
            Self::Aliases => {}
        }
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
        for (query, label, expected) in [
            (
                "SELECT city AS country FROM Places ORDER BY country",
                "country",
                ["Oslo", "Vienna"],
            ),
            (
                "SELECT city AS Country FROM Places ORDER BY country",
                "country",
                ["Oslo", "Vienna"],
            ),
            (
                "SELECT city AS country FROM Places ORDER BY Country",
                "country",
                ["Oslo", "Vienna"],
            ),
            (
                "SELECT city AS country FROM Places ORDER BY Places.country",
                "country",
                ["Vienna", "Oslo"],
            ),
            (
                r#"SELECT city AS "Place name" FROM Places ORDER BY "Place name" DESC"#,
                "Place name",
                ["Vienna", "Oslo"],
            ),
            (
                "SELECT DISTINCT city AS location FROM Places ORDER BY location",
                "location",
                ["Oslo", "Vienna"],
            ),
        ] {
            let result = sql(&mut client, query).await?;
            assert_eq!(result.fields, [(label.into(), 25)], "{query}");
            assert_eq!(result.column(), expected, "{query}");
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

        for (query, label) in [
            (
                "SELECT city AS location, country AS location FROM Places ORDER BY location",
                "location",
            ),
            (
                "SELECT city AS country, country FROM Places ORDER BY country",
                "country",
            ),
        ] {
            let message = format!("column reference \"{label}\" is ambiguous");
            assert_error(sql(&mut client, query).await, query, "42702", &message);
            send_describe(&mut client, query).await?;
            let description = read_rows(&mut client).await?;
            assert_eq!(description.fields, [(label.into(), 25), (label.into(), 25)]);
            assert!(description.rows.is_empty());
            send_requests(
                &mut client,
                &[(b'B', &[0; 8]), (b'E', &[0; 5]), (b'S', &[])],
            )
            .await?;
            let mut body = Vec::new();
            assert_eq!(read_message(&mut client, &mut body).await?, b'2');
            assert_eq!(read_message(&mut client, &mut body).await?, b'E');
            assert_server_error(&body, "42702", &message, query);
            assert_eq!(read_message(&mut client, &mut body).await?, b'Z');
        }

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

async fn described_result(client: &mut TcpStream, query: &str) -> Result<QueryOutput, WireError> {
    // Extended Execute sends rows, not its own RowDescription. Read the actual
    // execution header independently through the simple query protocol.
    let executed = sql(client, query).await?;
    send_describe(client, query).await?;
    let statement = read_rows(client).await?;
    assert_eq!(statement.fields, executed.fields, "statement: {query}");
    send_requests(
        client,
        &[
            (b'B', &[0; 8]),
            (b'D', b"P\0"),
            (b'E', &[0; 5]),
            (b'S', &[]),
        ],
    )
    .await?;
    let portal = read_rows(client).await?;
    assert_eq!(portal.fields, executed.fields, "portal: {query}");
    assert_eq!(portal.rows, executed.rows, "prepared rows: {query}");
    Ok(executed)
}

async fn check_sets(client: &mut TcpStream) -> Result<(), WireError> {
    let arm = "SELECT city, city FROM Places WHERE code = 47";
    for (op, count) in [
        ("UNION ALL", 2),
        ("UNION", 1),
        ("INTERSECT", 1),
        ("EXCEPT", 0),
    ] {
        let query = format!("{arm} {op} {arm}");
        let result = described_result(client, &query).await?;
        assert_eq!(
            result.fields,
            [("city".into(), 25), ("city".into(), 25)],
            "{op}"
        );
        assert_eq!(
            result.rows,
            vec![[Some("Oslo".into()), Some("Oslo".into())]; count],
            "{op}"
        );

        let query = format!(
            r#"(SELECT code AS city, city AS Country, code AS "Postal Code" FROM Places WHERE code = 47)
               {op} SELECT code AS id, city AS town, code AS number FROM Places WHERE code = 47"#
        );
        let result = described_result(client, &query).await?;
        assert_eq!(
            result.fields,
            [
                ("city".into(), 20),
                ("country".into(), 25),
                ("Postal Code".into(), 20),
            ],
            "{op}"
        );
        assert_eq!(
            result.rows,
            vec![[Some("47".into()), Some("Oslo".into()), Some("47".into())]; count],
            "{op}"
        );
    }
    Ok(())
}

async fn check_group_by(client: &mut TcpStream) -> Result<(), WireError> {
    for (query, label, oid, values) in [
        (
            "SELECT code AS nope FROM Places GROUP BY code ORDER BY code",
            "nope",
            20,
            ["43", "47"],
        ),
        (
            "SELECT city AS Country FROM Places GROUP BY city ORDER BY city",
            "country",
            25,
            ["Oslo", "Vienna"],
        ),
    ] {
        let result = described_result(client, query).await?;
        assert_eq!(result.fields, [(label.into(), oid)], "{query}");
        assert_eq!(result.column(), values, "{query}");
    }
    Ok(())
}

fn run(case: Projections) {
    testo::action::execute::<State, Projections, Projections>(
        State::default(),
        &[ActionInstance::Sync(case)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.projection_sources")]
fn aliases_label_values_without_rebinding_the_source() {
    run(Projections::Aliases);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.projection_sources")]
fn set_operations_preserve_repeated_columns() {
    run(Projections::Set);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.projection_sources")]
fn group_by_without_aggregates_describes_the_projection() {
    run(Projections::GroupBy);
}
