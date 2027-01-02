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
            .body("type Items { name: String age: Int big: Int f: Float r: Float32 recorded: DateTime }")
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
        ("SELECT 1 HAVING false", &[] as &[&[_]]),
        ("SELECT COUNT(*) HAVING true", one),
        ("SELECT CAST('éclair' AS VARCHAR(2)) FROM Items HAVING true", &[&[Some("éc")]]),
        ("SELECT CAST(name AS VARCHAR(10)) FROM Items GROUP BY name HAVING name = 'ann'", &[&[Some("ann")]]),
        ("SELECT 1 FROM Items HAVING COUNT(*) > 0 OR 1 / 0 > 0", one),
        ("SELECT COUNT(*) FROM Items WHERE age <> 1 AND 2 / (age - 1) > 1 HAVING true", one),
        ("SELECT COUNT(*) WHERE false HAVING COUNT(*) = 0", &[&[Some("0")]]),
        ("SELECT COUNT(*) FROM Items WHERE age = +'1' HAVING COUNT(*) = +'1'", one),
        ("SELECT COUNT(*) FROM Items WHERE age IN (-'2', 1) HAVING '1' IN (1, 2)", one),
        ("SELECT COUNT(*) FROM Items WHERE age BETWEEN -'42' AND 1 HAVING '1' BETWEEN 0 AND 2", one),
        ("SELECT COUNT(*) FROM Items WHERE age = 1 HAVING '1' NOT IN (2, 3)", one),
        ("SELECT COUNT(*) FROM Items WHERE age = 1 HAVING -'1' = -COUNT(*)", one),
        ("SELECT DISTINCT age AS n FROM Items GROUP BY age HAVING age = 1 ORDER BY n", one),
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
    sql(client, "CREATE TABLE Events (stamp TIMESTAMPTZ)").await?;
    sql(client, "INSERT INTO Events (stamp) VALUES ('2020-01-01T00:00:00Z'), ('2020-01-01T01:00:00+01:00'), ('2020-01-01T00:00:00.000000001Z')").await?;
    rows(
        client,
        "SELECT COUNT(*) FROM Events WHERE stamp = '2020-01-01T00:00:00Z' HAVING true",
        &[&[Some("2")]],
    )
    .await?;
    rows(
        client,
        "SELECT COUNT(*) FROM Events WHERE stamp > '2020-01-01T00:30:00Z' HAVING true",
        &[&[Some("0")]],
    )
    .await?;
    rows(
        client,
        "SELECT COUNT(*) FROM Events GROUP BY stamp HAVING true ORDER BY stamp",
        &[&[Some("2")], &[Some("1")]],
    )
    .await?;
    rows(
        client,
        "SELECT COUNT(DISTINCT stamp) FROM Events HAVING MAX(stamp) > MIN(stamp)",
        &[&[Some("2")]],
    )
    .await?;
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
    let width = vec!["1"; i16::MAX as usize + 1].join(",");
    cases.push((
        format!("SELECT {width} FROM Items HAVING false"),
        ("54011", "too many columns in HAVING result".into()),
    ));
    for (clause, context) in [
        ("WHERE 1 GROUP BY age HAVING true", "WHERE"),
        ("WHERE age > 100 GROUP BY age HAVING 1", "HAVING"),
        ("WHERE age > 100 GROUP BY age HAVING NOT 1", "NOT"),
        (
            "WHERE age > 100 GROUP BY age HAVING true AND 1",
            "Boolean expression",
        ),
        (
            "WHERE age > 100 GROUP BY age HAVING CASE WHEN 1 THEN true END",
            "CASE",
        ),
        (
            "WHERE age > 100 GROUP BY age HAVING COUNT(*) FILTER (WHERE 1) > 0",
            "FILTER",
        ),
    ] {
        cases.push((
            format!("SELECT age FROM Items {clause}"),
            (
                "42804",
                format!("argument of {context} must be type boolean"),
            ),
        ));
    }
    for (expression, message) in [
        ("+'oops'", "unary sign requires a numeric operand"),
        (
            "COALESCE('oops', 1)",
            "COALESCE result types cannot be matched",
        ),
        (
            "CASE WHEN true THEN 1 ELSE 'oops' END",
            "CASE result types cannot be matched",
        ),
    ] {
        cases.push((
            format!("SELECT {expression} FROM Items WHERE age > 100 GROUP BY age HAVING true"),
            ("42804", message.into()),
        ));
    }
    for predicate in [
        "(COUNT(*) > 1) = 'maybe'",
        "COUNT(*) = true",
        "AVG(age) = true",
        "COUNT(*) IN (true)",
        "COUNT(*) BETWEEN 0 AND false",
    ] {
        cases.push((
            format!("SELECT age FROM Items WHERE age > 100 GROUP BY age HAVING {predicate}"),
            ("42804", "values cannot be compared".into()),
        ));
    }
    // Each is refused although no row passes WHERE.
    for (text, code, message) in [
        (
            "SELECT DISTINCT LOWER(name) FROM Items GROUP BY LOWER(name), age HAVING true ORDER BY age",
            "42P10",
            "for SELECT DISTINCT, ORDER BY expressions must appear in select list",
        ),
        (
            "SELECT COUNT(*) FROM Items TABLESAMPLE BERNOULLI (50) HAVING true",
            "42601",
            "unsupported SQL: HAVING requires a simple table source",
        ),
        (
            "SELECT COUNT(*) FROM Items AS x(y) HAVING true",
            "42601",
            "unsupported SQL: alias column list in HAVING queries",
        ),
        (
            "SELECT COUNT(ALL *) FROM Items HAVING true",
            "42601",
            "unsupported SQL: COUNT(*) does not accept DISTINCT or ALL",
        ),
        (
            "SELECT TRY_CAST('x' AS BIGINT) FROM Items HAVING true",
            "42601",
            "unsupported SQL: unsupported HAVING expression: TRY_CAST('x' AS BIGINT)",
        ),
        (
            "SELECT SAFE_CAST('x' AS BIGINT) FROM Items HAVING true",
            "42601",
            "unsupported SQL: unsupported HAVING expression: SAFE_CAST('x' AS BIGINT)",
        ),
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
            "SELECT COUNT(*) FROM Items WHERE recorded > 'invalid' HAVING true",
            "22007",
            "invalid timestamp in HAVING query",
        ),
        (
            "SELECT COUNT(*) FROM generate_series(1, 3) HAVING true",
            "42601",
            "unsupported SQL: HAVING requires a simple table source",
        ),
        (
            "SELECT LOWER(42) FROM Items HAVING true",
            "42883",
            "function lower(bigint) does not exist",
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
