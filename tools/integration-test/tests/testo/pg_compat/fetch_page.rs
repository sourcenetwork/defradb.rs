use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{
    assert_error, prepared::send_requests, read_rows, run_session, send_describe, sql, Session,
    WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Pages;

impl Action for Pages {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Pages {
    type Output = ();
    const SCHEMA: Option<&'static str> =
        Some("type Items { code: String } type Tags { code: String }");

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "INSERT INTO Items (code) VALUES ('C'), ('B'), ('A')",
        )
        .await?;
        sql(&mut client, "INSERT INTO Tags (code) VALUES ('A'), ('B')").await?;
        let base = "SELECT code FROM Items ORDER BY code";
        let fields = vec![("code".to_owned(), 25)];
        for (clause, expected) in [
            ("", &["A", "B", "C"][..]),
            ("LIMIT 1", &["A"]),
            ("FETCH FIRST ROW ONLY", &["A"]),
            ("FETCH FIRST 2 ROWS ONLY", &["A", "B"]),
            ("FETCH FIRST NULL ROWS ONLY", &["A", "B", "C"]),
            ("OFFSET 9 ROWS FETCH NEXT ROW ONLY", &[]),
            ("OFFSET 1 ROW FETCH NEXT 1 ROW ONLY", &["B"]),
            ("FETCH FIRST 0 ROWS ONLY", &[]),
            ("OFFSET 1 ROW FETCH NEXT 0 ROWS ONLY", &[]),
        ] {
            let query = format!("{base} {clause}");
            let output = sql(&mut client, &query).await?;
            assert_eq!(output.fields, fields, "{query}");
            assert_eq!(output.column(), expected, "{query}");
        }
        let joined = "SELECT i.code FROM Items i JOIN Tags t ON i.code = t.code";
        assert_eq!(sql(&mut client, joined).await?.rows.len(), 2);
        for (query, message) in [
            (
                format!("{base} LIMIT 2 FETCH FIRST ROW ONLY"),
                "LIMIT with FETCH",
            ),
            (
                format!("{base} FETCH FIRST 1 ROW WITH TIES"),
                "FETCH WITH TIES",
            ),
            (
                format!("{base} FETCH FIRST 50 PERCENT ROWS ONLY"),
                "FETCH PERCENT",
            ),
            (format!("{joined} FETCH FIRST ROW ONLY"), "FETCH with JOIN"),
            (
                format!("({base}) FETCH FIRST ROW ONLY"),
                "FETCH requires an ordinary SELECT",
            ),
            (
                "SELECT DISTINCT code FROM Items FETCH NEXT ROW ONLY".into(),
                "FETCH requires an ordinary SELECT",
            ),
            (
                "SELECT COUNT(*) FROM Items FETCH NEXT 0 ROWS ONLY".into(),
                "FETCH requires an ordinary SELECT",
            ),
            (
                format!("{base} FETCH FIRST 1.5 ROWS ONLY"),
                "invalid FETCH quantity: 1.5",
            ),
            (
                "(SELECT code FROM Items FETCH FIRST 1.5 ROWS ONLY) UNION SELECT code FROM Items"
                    .into(),
                "invalid FETCH quantity: 1.5",
            ),
            (
                format!("SELECT code FROM Items EXCEPT (({base} FETCH FIRST 1 ROW WITH TIES))"),
                "FETCH WITH TIES",
            ),
        ] {
            let message = format!("unsupported SQL: {message}");
            assert_error(sql(&mut client, &query).await, &query, "42601", &message);
            send_describe(&mut client, &query).await?;
            assert_error(read_rows(&mut client).await, &query, "42601", &message);
        }
        let prepared = format!("{base} OFFSET 1 ROW FETCH NEXT $1 ROWS ONLY");
        let union = format!("({base} FETCH FIRST 0 ROWS ONLY) UNION ALL ({prepared})");
        for query in [&prepared, &union] {
            send_describe(&mut client, query).await?;
            assert_eq!(read_rows(&mut client).await?.fields, fields, "{query}");
            for (value, expected) in [(b'1', &["B"][..]), (b'0', &[]), (b'2', &["B", "C"])] {
                let bind = [0, 0, 0, 0, 0, 1, 0, 0, 0, 1, value, 0, 0];
                send_requests(
                    &mut client,
                    &[(b'B', &bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', b"")],
                )
                .await?;
                let output = read_rows(&mut client).await?;
                assert_eq!(output.fields, fields, "{query}");
                assert_eq!(output.column(), expected, "{query}");
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.fetch_page")]
fn fetch_bounds_the_ordered_rows() {
    testo::action::execute::<State, Pages, Pages>(State::default(), &[ActionInstance::Sync(Pages)]);
}
