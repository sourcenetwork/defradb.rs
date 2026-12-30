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
        let http = net::http::Client::new(edge.clone());
        let session = run_session(edge.clone(), PageSession { http });
        state.block_on(edge.spawn(session)).unwrap();
    }
}

struct PageSession {
    http: net::http::Client,
}

impl Session for PageSession {
    type Output = ();
    const SCHEMA: Option<&'static str> =
        Some("type Items { code: String } type Tags { code: String }");

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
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
        let view = self
            .http
            .post(format!("http://{addr}/api/v0/view"))
            .header("Content-Type", "application/json")
            .body(r#"{"Query":"Items { code }","SDL":"type ItemsView @materialized(if: true) { code: String }"}"#)
            .send()
            .await
            .unwrap();
        assert!(view.status().is_success(), "{}", view.text().await.unwrap());
        let refresh = self
            .http
            .post(format!("http://{addr}/api/v0/view/refresh?name=ItemsView"))
            .send()
            .await
            .unwrap();
        assert!(
            refresh.status().is_success(),
            "{}",
            refresh.text().await.unwrap()
        );
        for (clause, expected) in [
            ("ORDER BY code", &["A", "B", "C"][..]),
            ("ORDER BY code FETCH FIRST ROW ONLY", &["A"]),
            ("ORDER BY code FETCH FIRST 0 ROWS ONLY", &[]),
            ("WHERE code = 'A' FETCH FIRST 0 ROWS ONLY", &[]),
        ] {
            let query = format!("SELECT code FROM ItemsView {clause}");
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
                "SELECT code FROM Items GROUP BY code FETCH FIRST ROW ONLY".into(),
                "FETCH requires an ordinary SELECT",
            ),
            (
                "SELECT 1 FETCH FIRST ROW ONLY".into(),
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
        let chained = "(SELECT code FROM Items FETCH FIRST 1.5 ROWS ONLY) UNION SELECT code FROM Items UNION SELECT code FROM Items";
        let message = "set operation requires SELECT";
        assert_error(sql(&mut client, chained).await, chained, "0A000", message);
        send_describe(&mut client, chained).await?;
        assert_error(read_rows(&mut client).await, chained, "0A000", message);
        let prepared = format!("{base} OFFSET 1 ROW FETCH NEXT $1 ROWS ONLY");
        let union = format!("({base} FETCH FIRST 0 ROWS ONLY) UNION ALL ({prepared})");
        for query in [&prepared, &union] {
            send_describe(&mut client, query).await?;
            assert_eq!(read_rows(&mut client).await?.fields, fields, "{query}");
            for (value, expected) in [
                (Some(b'1'), &["B"][..]),
                (Some(b'0'), &[]),
                (None, &["B", "C"]),
                (Some(b'2'), &["B", "C"]),
            ] {
                let mut bind = vec![0, 0, 0, 0, 0, 1];
                if let Some(value) = value {
                    bind.extend([0, 0, 0, 1, value]);
                } else {
                    bind.extend((-1_i32).to_be_bytes());
                }
                bind.extend([0, 0]);
                send_requests(
                    &mut client,
                    &[(b'B', &bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', b"")],
                )
                .await?;
                let output = read_rows(&mut client).await?;
                assert_eq!(output.fields, fields, "{query}");
                assert_eq!(output.column(), expected, "{query}");
            }
            let fractional = b"\0\0\0\0\0\x01\0\0\0\x031.5\0\0";
            for (tag, payload) in [(b'D', &b"P\0"[..]), (b'E', &[0; 5])] {
                send_requests(
                    &mut client,
                    &[(b'B', fractional), (tag, payload), (b'S', b"")],
                )
                .await?;
                assert_error(
                    read_rows(&mut client).await,
                    query,
                    "42601",
                    "unsupported SQL: invalid FETCH quantity: 1.5",
                );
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
