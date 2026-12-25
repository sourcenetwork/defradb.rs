use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{prepared, query, rows, run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum Values {
    Accepted,
    Refused,
}

impl Action for Values {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let http = net::http::Client::new(edge.clone());
        let session = ValueSession { http, case: *self };
        state
            .block_on(edge.spawn(run_session(edge.clone(), session)))
            .unwrap();
    }
}

struct ValueSession {
    http: net::http::Client,
    case: Values,
}

impl Session for ValueSession {
    type Output = ();

    async fn exchange(
        self,
        mut client: TcpStream,
        addr: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        // SQL has no spelling for a 32-bit float column here, so SDL adds it.
        let response = self
            .http
            .post(format!("http://{addr}/api/v0/collections"))
            .body("type Items { name: String age: Int big: Int f: Float r: Float32 }")
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        sql(
            &mut client,
            "INSERT INTO Items (name, age, big, f, r) VALUES \
             ('ann', 1, 9007199254740993, 1.0, 1.5), \
             ('a_n', 2, 9007199254740992, 2.0, 2.5), \
             ('bob', 3, 5, 1e300, 0.5)",
        )
        .await?;
        match self.case {
            Values::Accepted => accepted(&mut client).await,
            Values::Refused => refused(&mut client).await,
        }
    }
}

async fn accepted(client: &mut TcpStream) -> Result<(), WireError> {
    let one: &[&[Option<&str>]] = &[&[Some("1")]];
    for (text, expected) in [
        // A group key keeps its column's type.
        (
            "SELECT f / 2 FROM Items GROUP BY f HAVING f / 2 = 0.5",
            &[&[Some("0.5")] as &[_]] as &[&[_]],
        ),
        (
            "SELECT f / 2 FROM Items GROUP BY f HAVING COUNT(*) > 0 ORDER BY f",
            &[&[Some("0.5")], &[Some("1.0")], &[Some("5e299")]],
        ),
        (
            "SELECT SUM(f / 4) FROM Items WHERE f < 10 HAVING true",
            &[&[Some("0.75")]],
        ),
        (
            "SELECT CASE WHEN age = 1 THEN 1 ELSE 1.5 END / 2 FROM Items GROUP BY age HAVING age = 1",
            &[&[Some("0.5")]],
        ),
        // A 32-bit float is a float.
        (
            "SELECT 1 + r FROM Items GROUP BY r HAVING r = '1.5'",
            &[&[Some("2.5")]],
        ),
        (
            "SELECT COUNT(*) FROM Items WHERE r = '1.5' HAVING true",
            one,
        ),
        // WHERE takes the conditions a query without HAVING takes.
        (
            "SELECT name FROM Items WHERE name IN ('ann', 'bob') GROUP BY name HAVING true ORDER BY 1",
            &[&[Some("ann")], &[Some("bob")]],
        ),
        (
            "SELECT name FROM Items WHERE name NOT IN ('ann', 'bob') GROUP BY name HAVING true",
            &[&[Some("a_n")]],
        ),
        (
            "SELECT name FROM Items WHERE name NOT IN ('ann', NULL) GROUP BY name HAVING true",
            &[],
        ),
        (
            "SELECT name FROM Items WHERE age BETWEEN 2 AND 5 GROUP BY name HAVING true ORDER BY 1",
            &[&[Some("a_n")], &[Some("bob")]],
        ),
        (
            "SELECT name FROM Items WHERE age NOT BETWEEN 2 AND 5 GROUP BY name HAVING true",
            &[&[Some("ann")]],
        ),
        (
            "SELECT name FROM Items WHERE name LIKE 'a%' GROUP BY name HAVING true ORDER BY 1",
            &[&[Some("a_n")], &[Some("ann")]],
        ),
        (
            "SELECT name FROM Items WHERE name ILIKE 'B%' GROUP BY name HAVING COUNT(*) IN (1, 7)",
            &[&[Some("bob")]],
        ),
        // A decimal literal is compared and cast by its exact value.
        (
            "SELECT CASE MAX(big) WHEN 9007199254740993.0 THEN 1 ELSE 0 END FROM Items HAVING true",
            one,
        ),
        (
            "SELECT CASE MAX(big) WHEN 9007199254740992.0 THEN 1 ELSE 0 END FROM Items HAVING true",
            &[&[Some("0")]],
        ),
        (
            "SELECT CAST(9007199254740993.0 AS BIGINT) FROM Items HAVING true",
            &[&[Some("9007199254740993")]],
        ),
        // Clauses around the parentheses belong to the query.
        (
            "(SELECT age FROM Items GROUP BY age HAVING COUNT(*) > 0) ORDER BY age DESC LIMIT 1",
            &[&[Some("3")]],
        ),
        // An unused CTE changes nothing.
        (
            "WITH c AS (SELECT 1) SELECT COUNT(*) FROM Items WHERE age = 1 HAVING true",
            one,
        ),
        // NULL is no limit, and parentheses are allowed.
        (
            "SELECT age FROM Items GROUP BY age HAVING true ORDER BY age LIMIT NULL OFFSET NULL",
            &[&[Some("1")], &[Some("2")], &[Some("3")]],
        ),
        (
            "SELECT age FROM Items GROUP BY age HAVING true ORDER BY age LIMIT (1)",
            one,
        ),
        // DISTINCT compares numbers, not their spelling.
        (
            "SELECT DISTINCT CASE WHEN f > 1 THEN 1.0 ELSE 1 END FROM Items GROUP BY f HAVING true",
            &[&[Some("1.0")]],
        ),
        // A repeated label is ambiguous only between different expressions.
        (
            "SELECT age AS x, age AS x FROM Items GROUP BY age HAVING age = 1 ORDER BY x",
            &[&[Some("1"), Some("1")]],
        ),
        // `public` is the only schema.
        (
            "SELECT COUNT(*) FROM Items WHERE public.Items.age = 1 HAVING true",
            one,
        ),
        // A number compared with text is that text.
        (
            "SELECT COUNT(*) FROM Items WHERE name = 1e999 HAVING true",
            &[&[Some("0")]],
        ),
    ] {
        rows(client, text, expected).await?;
    }
    prepared(
        client,
        "SELECT age FROM Items WHERE age = 1 GROUP BY age HAVING true AND $1 = 1",
        &["age"],
        &[20],
        one,
    )
    .await
}

async fn refused(client: &mut TcpStream) -> Result<(), WireError> {
    let grouped = "SELECT age, COUNT(*) FROM Items GROUP BY age HAVING COUNT(*) > 0";
    let unsupported = |clause: &str| {
        (
            "42601",
            format!("unsupported SQL: {clause} is not supported in HAVING queries"),
        )
    };
    let mut cases = vec![
        (
            format!("{grouped} FETCH FIRST 1 ROW ONLY"),
            unsupported("FETCH"),
        ),
        (format!("{grouped} FOR UPDATE"), unsupported("FOR")),
        (
            format!("{grouped} QUALIFY COUNT(*) > 1"),
            unsupported("QUALIFY"),
        ),
        (
            grouped.replace("SELECT", "SELECT TOP 1"),
            unsupported("TOP"),
        ),
        (
            grouped.replace("SELECT", "SELECT DISTINCT ON (age)"),
            unsupported("DISTINCT ON"),
        ),
        (
            grouped.replace(" FROM", " INTO copied FROM"),
            unsupported("SELECT INTO"),
        ),
        (
            format!("WITH Items AS (SELECT 1) {grouped}"),
            unsupported("WITH"),
        ),
    ];
    // Each is refused although no row passes WHERE.
    for (text, code, message) in [
        (
            "SELECT COUNT(*) FROM Items WHERE age > 100 GROUP BY missing HAVING true",
            "42703",
            "column \"missing\" does not exist",
        ),
        (
            "SELECT COUNT(*) FROM Items WHERE age > 100 GROUP BY 9 HAVING true",
            "42P10",
            "GROUP BY position 9 is not in select list",
        ),
        (
            "SELECT COUNT(*) FROM Items WHERE age > 100 HAVING true ORDER BY 99",
            "42P10",
            "ORDER BY position 99 is not in select list",
        ),
        (
            "SELECT COUNT(*) AS x, SUM(age) AS x FROM Items HAVING true ORDER BY x",
            "42702",
            "ORDER BY \"x\" is ambiguous",
        ),
        (
            "SELECT age FROM Items WHERE age > 100 GROUP BY age HAVING COUNT(*) = 'many'",
            "42804",
            "values cannot be compared",
        ),
        (
            "SELECT SUM(name) FROM Items WHERE age > 100 HAVING COUNT(*) = 0",
            "42883",
            "function sum(text) does not exist",
        ),
        (
            "SELECT AVG(age > 1) FROM Items HAVING true",
            "42883",
            "function avg(boolean) does not exist",
        ),
        (
            "SELECT CAST(-9223372036854775808.5 AS BIGINT) FROM Items HAVING true",
            "22003",
            "bigint out of range",
        ),
        (
            "SELECT CAST('x' AS DOUBLE PRECISION) FROM Items HAVING true",
            "22P02",
            "invalid input syntax for type double precision: \"x\"",
        ),
        (
            "SELECT CAST(true AS DOUBLE PRECISION) FROM Items HAVING true",
            "42846",
            "cannot cast value to double precision",
        ),
        (
            "SELECT COUNT(*) FROM Items WHERE other.Items.age = 1 HAVING true",
            "42703",
            "column \"other.Items.age\" does not exist",
        ),
    ] {
        cases.push((text.into(), (code, message.into())));
    }
    for (text, (code, message)) in cases {
        let response = query(client, &text).await?;
        assert_eq!(response.error, Some((code.into(), message)), "{text}");
        assert_eq!(response.kinds, b"EZ", "{text}");
    }
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
#[mantra_macros::req_test("defra.pg_compat.having.exact_equality")]
fn having_queries_keep_types_conditions_and_paging() {
    testo::action::execute::<State, Values, Values>(
        State::default(),
        &[ActionInstance::Sync(Values::Accepted)],
    );
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
fn having_refuses_what_it_does_not_apply() {
    testo::action::execute::<State, Values, Values>(
        State::default(),
        &[ActionInstance::Sync(Values::Refused)],
    );
}
