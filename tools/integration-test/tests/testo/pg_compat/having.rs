use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

mod average;
mod join;
mod join_memory;
mod join_numbers;
mod join_snapshot;
mod memory;
mod values;

use super::{read_message, run_session, send_query, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum Having {
    Implicit,
    Grouped,
}

impl Action for Having {
    type TState = State;
    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

#[derive(Debug, Default)]
struct Response {
    kinds: Vec<u8>,
    labels: Vec<String>,
    types: Vec<u32>,
    rows: Vec<Vec<Option<String>>>,
    error: Option<(String, String)>,
}

async fn query(client: &mut TcpStream, text: &str) -> Result<Response, WireError> {
    send_query(client, text).await?;
    read_response(client).await
}

async fn read_response(client: &mut TcpStream) -> Result<Response, WireError> {
    let mut response = Response::default();
    let mut body = Vec::new();
    loop {
        let kind = read_message(client, &mut body).await?;
        response.kinds.push(kind);
        match kind {
            b'Z' => return Ok(response),
            b'T' => {
                let count = u16::from_be_bytes(body[..2].try_into().unwrap());
                let mut rest = &body[2..];
                for _ in 0..count {
                    let end = rest.iter().position(|byte| *byte == 0).unwrap();
                    response
                        .labels
                        .push(String::from_utf8(rest[..end].to_vec()).unwrap());
                    response.types.push(u32::from_be_bytes(
                        rest[end + 7..end + 11].try_into().unwrap(),
                    ));
                    rest = &rest[end + 19..];
                }
            }
            b'D' => {
                let count = u16::from_be_bytes(body[..2].try_into().unwrap());
                let mut rest = &body[2..];
                let mut row = Vec::new();
                for _ in 0..count {
                    let length = i32::from_be_bytes(rest[..4].try_into().unwrap());
                    rest = &rest[4..];
                    row.push(if length < 0 {
                        None
                    } else {
                        let value = String::from_utf8(rest[..length as usize].to_vec()).unwrap();
                        rest = &rest[length as usize..];
                        Some(value)
                    });
                }
                response.rows.push(row);
            }
            b'E' => {
                let field = |tag| {
                    body.split(|byte| *byte == 0)
                        .find_map(|part| part.strip_prefix(&[tag]))
                        .map(|bytes| String::from_utf8(bytes.to_vec()).unwrap())
                        .unwrap()
                };
                response.error = Some((field(b'C'), field(b'M')));
            }
            _ => {}
        }
    }
}

async fn message(client: &mut TcpStream, kind: u8, body: &[u8]) -> Result<(), WireError> {
    client.write_all(&[kind]).await?;
    client
        .write_all(&((body.len() + 4) as u32).to_be_bytes())
        .await?;
    client.write_all(body).await?;
    Ok(())
}

async fn prepared(
    client: &mut TcpStream,
    text: &str,
    labels: &[&str],
    types: &[u32],
    expected: &[&[Option<&str>]],
) -> Result<(), WireError> {
    let mut parse = b"having\0".to_vec();
    parse.extend_from_slice(text.as_bytes());
    parse.push(0);
    parse.extend_from_slice(&0u16.to_be_bytes());
    message(client, b'P', &parse).await?;
    message(client, b'D', b"Shaving\0").await?;
    message(client, b'S', &[]).await?;
    let described = read_response(client).await?;
    assert!(described.error.is_none(), "{text}: {described:?}");
    assert_eq!(described.kinds, b"1tTZ");
    assert_eq!(described.labels, labels);
    assert_eq!(described.types, types);
    for (value, empty) in [("1", false), ("10", true)] {
        let mut bind = b"\0having\0".to_vec();
        bind.extend_from_slice(&0u16.to_be_bytes());
        bind.extend_from_slice(&1u16.to_be_bytes());
        bind.extend_from_slice(&(value.len() as i32).to_be_bytes());
        bind.extend_from_slice(value.as_bytes());
        bind.extend_from_slice(&0u16.to_be_bytes());
        message(client, b'B', &bind).await?;
        message(client, b'E', b"\0\0\0\0\0").await?;
        message(client, b'S', &[]).await?;
        let executed = read_response(client).await?;
        assert!(executed.error.is_none(), "{text}: {executed:?}");
        let expected = if empty {
            Vec::new()
        } else {
            expected
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|value| value.map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        assert_eq!(executed.rows, expected, "{text}");
        let mut kinds = vec![b'2'];
        kinds.extend(std::iter::repeat_n(b'D', expected.len()));
        kinds.extend(b"CZ");
        assert_eq!(executed.kinds, kinds, "{text}");
    }
    Ok(())
}

async fn rows(
    client: &mut TcpStream,
    text: &str,
    expected: &[&[Option<&str>]],
) -> Result<Response, WireError> {
    let response = query(client, text).await?;
    assert!(response.error.is_none(), "{text}: {response:?}");
    let expected = expected
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| value.map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(response.rows, expected, "{text}");
    let mut kinds = vec![b'T'];
    kinds.extend(std::iter::repeat_n(b'D', expected.len()));
    kinds.extend(b"CZ");
    assert_eq!(response.kinds, kinds, "{text}");
    Ok(response)
}

impl Session for Having {
    type Output = ();
    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        sql(
            &mut client,
            "CREATE TABLE Samples (name TEXT, age INTEGER, big BIGINT)",
        )
        .await?;
        sql(&mut client,"INSERT INTO Samples (name, age, big) VALUES ('Alice',10,9007199254740993), ('ALICE',10,9007199254740992), ('Bob',NULL,NULL)").await?;
        match self {
            Self::Implicit => {
                prepared(
                    &mut client,
                    "SELECT COUNT(*) FROM Samples HAVING COUNT(*) > $1",
                    &["count"],
                    &[20],
                    &[&[Some("3")]],
                )
                .await?;
                let result = rows(
                    &mut client,
                    "SELECT COUNT(*) AS x, SUM(age) AS x FROM Samples HAVING SUM(age)>10",
                    &[&[Some("3"), Some("20")]],
                )
                .await?;
                assert_eq!(result.labels, ["x", "x"]);
                assert_eq!(result.types, [20, 20]);
                rows(&mut client,"SELECT COUNT(*), COUNT(DISTINCT age) FROM Samples HAVING COUNT(DISTINCT age)=1",&[&[Some("3"),Some("1")]]).await?;
                rows(
                    &mut client,
                    "SELECT COUNT(*) FROM Samples HAVING COUNT(*) FILTER (WHERE age>18)=0",
                    &[&[Some("3")]],
                )
                .await?;
                rows(&mut client,"SELECT COUNT(age), COUNT(NULL), COUNT(age+1), COUNT(CASE WHEN age>5 THEN 1 END) FROM Samples HAVING COUNT(age)=2",&[&[Some("2"),Some("0"),Some("2"),Some("2")]]).await?;
                rows(&mut client,"SELECT SUM(DISTINCT age), AVG(age), MIN(age), MAX(big) FROM Samples HAVING MAX(big)>9007199254740992",&[&[Some("10"),Some("10.0"),Some("10"),Some("9007199254740993")]]).await?;
                rows(&mut client,"SELECT COUNT(DISTINCT CASE WHEN name='Bob' THEN 1.0 ELSE 1 END) FROM Samples HAVING COUNT(*)>0",&[&[Some("1")]]).await?;
                rows(&mut client, "SELECT COUNT(*) FROM Samples HAVING NULL", &[]).await?;
                // Decimal and oversized literals keep their exact position
                // between bigints, on either side and under a sign.
                for (predicate, kept) in [
                    ("MAX(big) = 9007199254740993.0", true),
                    ("MAX(big) = 9007199254740992.0", false),
                    ("MAX(big) < 9007199254740993.5", true),
                    ("9007199254740992.5 < MAX(big)", true),
                    ("-MAX(big) = -9007199254740993.0", true),
                    ("MAX(big) < 9223372036854775808", true),
                    ("MIN(big) > -9223372036854775808", true),
                    ("CAST(40000 AS INTEGER) > 0", true),
                    ("CAST(2.5 AS INTEGER) = 3", true),
                    ("CAST('12' AS SMALLINT) = 12", true),
                    // A literal takes the type it is compared with.
                    ("COUNT(*) = '3'", true),
                    ("'+3' < COUNT(*)", false),
                    ("AVG(age) = '10.0'", true),
                    ("(COUNT(*) = 3) = 'TRUE'", true),
                    ("COUNT(*) FILTER (WHERE name = 5) = 0", true),
                    ("SUM(CASE age WHEN '10' THEN 1 END) = 2", true),
                ] {
                    let one: &[&[Option<&str>]] = &[&[Some("3")]];
                    let text = format!("SELECT COUNT(*) FROM Samples HAVING {predicate}");
                    rows(&mut client, &text, if kept { one } else { &[] }).await?;
                }
                let result = rows(
                    &mut client,
                    "SELECT 9223372036854775808 FROM Samples HAVING COUNT(*) > 0",
                    &[&[Some("9.223372036854776e18")]],
                )
                .await?;
                assert_eq!(result.types, [701]);
                rows(&mut client,"SELECT COUNT(*),SUM(age),AVG(age),MIN(age),MAX(age) FROM Samples WHERE age>100 HAVING COUNT(*)=0",&[&[Some("0"),None,None,None,None]]).await?;
                rows(
                    &mut client,
                    "SELECT COUNT(*) FROM Samples HAVING COUNT(*) > +1 AND NOT (COUNT(*)<2)",
                    &[&[Some("3")]],
                )
                .await?;
                rows(
                    &mut client,
                    "SELECT COUNT(*) FROM Samples HAVING COUNT(*)=0",
                    &[],
                )
                .await?;
                for (predicate,code,message) in [
                    ("COUNT(*) OVER ()>1","42601","unsupported SQL: aggregate window functions are not supported in HAVING queries"),
                    ("COUNT(age,age)>1","42601","unsupported SQL: aggregate functions require exactly one argument"),
                    ("COUNT(*)+0","42804","argument of HAVING must be type boolean"),
                    ("missing>1","42703","column \"missing\" does not exist"),
                    ("age>1","42803","column \"age\" must appear in the GROUP BY clause or be used in an aggregate function"),
                    ("COUNT(*)>1e999","22003","numeric value out of range: 1e999"),
                    ("COUNT(*)='many'","42804","values cannot be compared"),
                    ("COUNT(*) FILTER (WHERE age='many')>0","42601","unsupported SQL: invalid integer: many"),
                    ("(COUNT(*)>1)='maybe'","42804","values cannot be compared"),
                    ("CAST(40000 AS SMALLINT)>0","22003","smallint out of range"),
                    ("CAST(3000000000 AS INTEGER)>0","22003","integer out of range"),
                    ("CAST(1e30 AS BIGINT)>0","22003","bigint out of range"),
                    ("CAST('x' AS BIGINT)>0","22P02","invalid input syntax for type bigint: \"x\""),
                ] {
                    let text=format!("SELECT COUNT(*) FROM Samples HAVING {predicate}");
                    let response=query(&mut client,&text).await?;
                    assert_eq!(response.error,Some((code.into(),message.into())),"{text}");
                    assert_eq!(response.kinds,b"EZ","{text}");
                }
            }
            Self::Grouped => {
                for predicate in [
                    "(NULL NOT LIKE 'x') IS NULL",
                    "(NULL NOT ILIKE 'x') IS NULL",
                    "('x' LIKE NULL) IS NULL",
                    "('x' LIKE NULL ESCAPE '!!') IS NULL",
                    "(NULL LIKE 'a!' ESCAPE '!') IS NULL",
                    // How a parameter bound to `123` reads.
                    "'123' LIKE 123",
                    "'a%' LIKE 'a!%' ESCAPE '!'",
                    "'abc' NOT LIKE 'a!%' ESCAPE '!'",
                    "'A%' ILIKE 'a!%' ESCAPE '!'",
                    r"'a%' LIKE 'a\%'",
                    r"'a\bc' LIKE 'a\%' ESCAPE ''",
                    "'abc' LIKE 'a_c'",
                ] {
                    rows(
                        &mut client,
                        &format!("SELECT COUNT(*) FROM Samples HAVING {predicate}"),
                        &[&[Some("3")]],
                    )
                    .await?;
                }
                for (predicate, message) in [
                    ("'a' LIKE 'a' ESCAPE '!!'", "invalid escape string"),
                    ("NULL LIKE 'a' ESCAPE '!!'", "invalid escape string"),
                    ("NULL NOT ILIKE 'a' ESCAPE '!!'", "invalid escape string"),
                    (
                        "'ab' LIKE 'a!' ESCAPE '!'",
                        "LIKE pattern must not end with escape character",
                    ),
                ] {
                    let text = format!("SELECT COUNT(*) FROM Samples HAVING {predicate}");
                    let response = query(&mut client, &text).await?;
                    assert_eq!(
                        response.error,
                        Some(("22025".into(), message.into())),
                        "{text}"
                    );
                    assert_eq!(response.kinds, b"EZ", "{text}");
                }
                rows(&mut client, "(SELECT age, COUNT(*) FROM Samples GROUP BY age HAVING COUNT(*)>0) ORDER BY age NULLS FIRST LIMIT 1 OFFSET 1", &[&[Some("10"),Some("2")]]).await?;
                rows(
                    &mut client,
                    "SELECT 1 / COUNT(*) FROM Samples WHERE age > 100 HAVING true LIMIT 0",
                    &[],
                )
                .await?;
                for (text, message) in [
                    (
                        "(SELECT COUNT(*) FROM Samples HAVING true LIMIT 1) LIMIT 1",
                        "multiple LIMIT clauses not allowed",
                    ),
                    (
                        "(SELECT COUNT(*) FROM Samples HAVING true OFFSET 1) OFFSET 1",
                        "multiple OFFSET clauses not allowed",
                    ),
                    (
                        "(SELECT COUNT(*) FROM Samples HAVING true ORDER BY 1) ORDER BY 1",
                        "multiple ORDER BY clauses not allowed",
                    ),
                    (
                        "SELECT COUNT(*) FROM Samples HAVING true FETCH FIRST 1 ROW ONLY",
                        "unsupported SQL: FETCH is not supported in HAVING queries",
                    ),
                    (
                        "SELECT COUNT(*) FROM Samples HAVING true FOR UPDATE",
                        "unsupported SQL: FOR is not supported in HAVING queries",
                    ),
                ] {
                    let response = query(&mut client, text).await?;
                    assert_eq!(
                        response.error,
                        Some(("42601".into(), message.into())),
                        "{text}"
                    );
                    assert_eq!(response.kinds, b"EZ", "{text}");
                }
                sql(&mut client, "CREATE TABLE Single (age INTEGER)").await?;
                sql(&mut client, "INSERT INTO Single (age) VALUES (30)").await?;
                rows(
                    &mut client,
                    "SELECT age,COUNT(*) AS age FROM Single GROUP BY age HAVING COUNT(*)>1",
                    &[],
                )
                .await?;
                let result = rows(
                    &mut client,
                    "SELECT age, COUNT(*) AS age FROM Samples GROUP BY age HAVING COUNT(*)>1",
                    &[&[Some("10"), Some("2")]],
                )
                .await?;
                assert_eq!(result.labels, ["age", "age"]);
                for group in ["1", "who", "LOWER(name)"] {
                    rows(&mut client,&format!("SELECT LOWER(name) AS who, COUNT(*) AS n FROM Samples GROUP BY {group} HAVING COUNT(*)>1 LIMIT 1"),&[&[Some("alice"),Some("2")]]).await?;
                }
                rows(
                    &mut client,
                    "SELECT age AS value, COUNT(*) FROM Samples GROUP BY age HAVING age>5",
                    &[&[Some("10"), Some("2")]],
                )
                .await?;
                rows(&mut client,"SELECT age,COUNT(*) FROM Samples GROUP BY age HAVING COUNT(*)>=1 ORDER BY age NULLS FIRST LIMIT 1 OFFSET 1",&[&[Some("10"),Some("2")]]).await?;
                rows(&mut client,"SELECT age,COUNT(*) AS n,COUNT(DISTINCT age) AS n FROM Samples GROUP BY age HAVING COUNT(DISTINCT age)=1",&[&[Some("10"),Some("2"),Some("1")]]).await?;
                rows(
                    &mut client,
                    "SELECT name,COUNT(*) FROM Samples GROUP BY name HAVING COUNT(*)>1",
                    &[],
                )
                .await?;
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
#[mantra_macros::req_test("defra.pg_compat.having.aggregate_binding")]
#[mantra_macros::req_test("defra.pg_compat.having.exact_equality")]
fn implicit_groups_keep_expression_identity() {
    testo::action::execute::<State, Having, Having>(
        State::default(),
        &[ActionInstance::Sync(Having::Implicit)],
    );
}

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
#[mantra_macros::req_test("defra.pg_compat.having.compound_predicates")]
fn grouped_values_are_filtered_before_pagination() {
    testo::action::execute::<State, Having, Having>(
        State::default(),
        &[ActionInstance::Sync(Having::Grouped)],
    );
}
