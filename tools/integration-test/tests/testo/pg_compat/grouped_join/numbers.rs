use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

use super::super::{run_session, sql, QueryOutput, Session, WireError};
use super::run;

#[derive(Clone, Copy, Debug, Serialize)]
enum Numbers {
    StoredValues,
    ScalarKeys,
}

impl Action for Numbers {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::StoredValues => stored_values(state),
            Self::ScalarKeys => scalar_keys(state),
        }
    }
}

// SQL DDL maps REAL to Float64 and SQL string literals stay strings. Seed
// Float32 and nested JSON through the same node's schema and mutation APIs.
struct Samples {
    http: net::http::Client,
}

impl Session for Samples {
    type Output = [QueryOutput; 6];

    async fn exchange(
        self,
        mut client: TcpStream,
        address: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let base = format!("http://{address}/api/v0");
        self.http
            .post(format!("{base}/collections"))
            .header("Content-Type", "text/plain")
            .body(
                "type Samples { seq: Int bucket: Int rate: Float32 delta: Float64 payload: JSON \
                 amount: JSON wide: Float64 }",
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let mutation = r"mutation {
            add_Samples(input: [
                {seq: 1, bucket: 1, rate: 0.1, delta: 1.0, amount: 0.1, payload: {items: [{x: 1}]}}
                {seq: 2, bucket: 1, delta: 1.0, amount: 0.10000000149011612, payload: {items: [{x: 1.0}]}}
                {seq: 3, bucket: 2, delta: -2.0, amount: 9007199254740992, wide: 9007199254740992.0,
                 payload: {items: [{x: 9007199254740992}]}}
                {seq: 4, bucket: 2, amount: 9007199254740993, payload: {items: [{x: 9007199254740993}]}}
                {seq: 5, bucket: 2, payload: {items: [{x: 9007199254740991}]}}
            ]) { seq }
        }";
        let result: Value = self
            .http
            .post(format!("{base}/graphql"))
            .json(&json!({"query": mutation}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(result["data"]["add_Samples"].is_array(), "{result}");

        Ok([
            sql(
                &mut client,
                "SELECT MIN(r.rate) AS sample, SUM(r.rate) AS total, AVG(r.rate) AS mean, \
                 AVG(r.delta) AS balance, COUNT(r.delta) AS n \
                 FROM Samples l JOIN Samples r ON l.seq = r.seq",
            )
            .await?,
            sql(
                &mut client,
                "SELECT MIN(l.seq) AS firstseq, COUNT(*) AS n FROM Samples l \
                 JOIN Samples r ON l.seq = r.seq GROUP BY r.payload",
            )
            .await?,
            sql(
                &mut client,
                "SELECT l.bucket, COUNT(DISTINCT r.payload) AS d FROM Samples l \
                 JOIN Samples r ON l.seq = r.seq GROUP BY l.bucket",
            )
            .await?,
            sql(
                &mut client,
                "SELECT l.seq FROM Samples l JOIN Samples r ON l.amount = r.wide",
            )
            .await?,
            sql(
                &mut client,
                "SELECT r.seq FROM Samples l JOIN Samples r ON l.wide = r.amount",
            )
            .await?,
            sql(
                &mut client,
                "SELECT l.seq FROM Samples l JOIN Samples r ON l.amount = r.rate",
            )
            .await?,
        ])
    }
}

fn stored_values(state: &mut State) {
    let edge = edge::testing::edge();
    let http = net::http::Client::new(edge.clone());
    let [floats, mut groups, mut distinct, left, right, real] = state
        .block_on(edge.spawn(run_session(edge.clone(), Samples { http })))
        .unwrap();
    assert_eq!(
        floats.fields,
        [
            ("sample", 700),
            ("total", 701),
            ("mean", 701),
            ("balance", 701),
            ("n", 20)
        ]
        .map(|(name, oid)| (name.to_owned(), oid))
    );
    assert_eq!(floats.rows.len(), 1);
    let row = &floats.rows[0];
    let number = |i: usize| row[i].as_deref().unwrap().parse::<f64>().unwrap();
    let widened = f64::from(0.1_f32);
    assert_eq!(number(1), widened);
    assert_eq!(number(2), widened);
    assert_eq!(number(3), 0.0);
    assert_eq!(row[4].as_deref(), Some("3"));

    // Group 1 with 1.0, but don't round nested integers through f64.
    groups.rows.sort_unstable();
    assert_eq!(
        groups.rows,
        [["1", "2"], ["3", "1"], ["4", "1"], ["5", "1"]].map(|row| row.map(|v| Some(v.to_owned())))
    );
    distinct.rows.sort_unstable();
    assert_eq!(
        distinct.rows,
        [["1", "1"], ["2", "3"]].map(|row| row.map(|v| Some(v.to_owned())))
    );
    assert_eq!(left.column(), ["3"]);
    assert_eq!(right.column(), ["3"]);
    // Only the exact widening of 0.1_f32 matches the REAL column.
    assert_eq!(real.column(), ["2"]);
}

fn scalar_keys(state: &mut State) {
    let mut responses = run(
        state,
        &[
            "CREATE TABLE Payloads (id BIGINT, amount JSONB, label TEXT)",
            "CREATE TABLE Rates (rate FLOAT8)",
            "INSERT INTO Payloads (id, amount, label) VALUES \
             (9007199254740992, 1.5, '1.5'), (9007199254740993, '\"1.5\"', '1.5')",
            "INSERT INTO Rates (rate) VALUES (1.5)",
        ],
        [
            "SELECT p.id, COUNT(*) AS n FROM Payloads p JOIN Rates r \
             ON p.amount = r.rate GROUP BY p.id",
            "SELECT p.id, COUNT(*) AS n FROM Rates r JOIN Payloads p \
             ON r.rate = p.amount GROUP BY p.id",
            "SELECT l.id AS src, r.id AS dst, COUNT(*) AS n FROM Payloads l \
             JOIN Payloads r ON l.amount = r.amount GROUP BY l.id, r.id",
            "SELECT l.amount, l.label, COUNT(*) AS n FROM Payloads l \
             JOIN Payloads r ON l.id = r.id GROUP BY l.amount, l.label",
            "INSERT INTO Payloads (id, amount) VALUES (2, 2), (3, '\"2\"')",
            "SELECT r.id FROM Payloads l JOIN Payloads r ON l.id = r.amount",
            "SELECT l.id FROM Payloads l JOIN Payloads r ON l.amount = r.id",
        ],
        [],
    );
    for _ in 0..2 {
        assert_eq!(
            responses.next().unwrap().unwrap().rows,
            [["9007199254740992", "1"].map(|v| Some(v.to_owned()))]
        );
    }
    let mut rows = responses.next().unwrap().unwrap().rows;
    rows.sort_unstable();
    assert_eq!(
        rows,
        ["9007199254740992", "9007199254740993"]
            .map(|id| [id, id, "1"].map(|v| Some(v.to_owned())))
    );
    let mut keys = responses.next().unwrap().unwrap();
    assert_eq!(
        keys.fields,
        [
            ("amount".to_owned(), 3802),
            ("label".to_owned(), 25),
            ("n".to_owned(), 20)
        ]
    );
    keys.rows.sort_unstable();
    assert_eq!(
        keys.rows,
        [[r#""1.5""#, "1.5", "1"], ["1.5", "1.5", "1"]].map(|row| row.map(|v| Some(v.to_owned())))
    );
    responses.next().unwrap().unwrap();
    for _ in 0..2 {
        assert_eq!(responses.next().unwrap().unwrap().column(), ["2"]);
    }
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joined_aggregates_preserve_real_and_nested_json_numbers() {
    testo::action::execute::<State, Numbers, Numbers>(
        State::default(),
        &[ActionInstance::Sync(Numbers::StoredValues)],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_match_json_numbers_but_not_numeric_strings() {
    testo::action::execute::<State, Numbers, Numbers>(
        State::default(),
        &[ActionInstance::Sync(Numbers::ScalarKeys)],
    );
}
