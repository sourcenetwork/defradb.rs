use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::prepared::send_requests;
use super::{
    assert_server_error, read_message, read_rows, run_session, send_describe, send_parse, sql,
    Session, TcpStream, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
enum SetPositions {
    Columns,
    Equality,
    Errors,
}

impl Action for SetPositions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

fn run(action: SetPositions) {
    testo::action::execute::<State, SetPositions, SetPositions>(
        State::default(),
        &[ActionInstance::Sync(action)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.set_positions")]
fn set_columns_follow_each_select_list() {
    run(SetPositions::Columns);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.set_positions")]
fn set_equality_uses_the_whole_projected_row() {
    run(SetPositions::Equality);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.set_positions")]
fn invalid_set_inputs_fail_before_returning_rows() {
    run(SetPositions::Errors);
}

impl Session for SetPositions {
    type Output = ();
    // CREATE TABLE maps REAL to Float64. Use an actual Float32 source.
    const SCHEMA: Option<&'static str> =
        Some("type Samples { seq: Int rate: Float32 wide: Float64 }");

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), WireError> {
        for setup in [
            "CREATE TABLE Author (name TEXT, title TEXT, n INTEGER)",
            "CREATE TABLE Book (title TEXT, name TEXT, qty INTEGER, price DOUBLE PRECISION)",
            "INSERT INTO Author (name, title, n) VALUES ('Ada', 'Dr', 1), ('Ada', 'Dr', 2), ('Pat', 'Ms', 3), ('Pat', 'Ms', 4), (NULL, 'Mr', 5)",
            "INSERT INTO Book (title, name, qty, price) VALUES ('Notes', 'Kay', 1, 1.5), ('Ada', 'Dr', 2, 2.0), ('Ada', 'Sir', 3, 3.0), (NULL, 'Mr', 4, 4.0)",
        ] {
            sql(&mut client, setup).await?;
        }
        match self {
            Self::Columns => columns(&mut client).await,
            Self::Equality => equality(&mut client).await,
            Self::Errors => errors(&mut client).await,
        }
    }
}

async fn check<const N: usize>(
    client: &mut TcpStream,
    query: &str,
    fields: [(&str, u32); N],
    rows: &[[Option<&str>; N]],
) -> Result<(), WireError> {
    let fields = fields.map(|(name, oid)| (name.to_owned(), oid));
    let mut expected: Vec<_> = rows
        .iter()
        .map(|row| row.map(|v| v.map(str::to_owned)))
        .collect();
    expected.sort_unstable();
    send_describe(client, query).await?;
    assert_eq!(read_rows(client).await?.fields, fields, "{query}");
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
    for mut output in [read_rows(client).await?, sql(client, query).await?] {
        assert_eq!(output.fields, fields, "{query}");
        output.rows.sort_unstable();
        assert_eq!(output.rows, expected, "{query}");
    }
    Ok(())
}

async fn columns(client: &mut TcpStream) -> Result<(), WireError> {
    check(
        client,
        "SELECT name FROM Author WHERE n = 1 UNION ALL SELECT title FROM Book WHERE qty = 1",
        [("name", 25)],
        &[[Some("Ada")], [Some("Notes")]],
    )
    .await?;
    check(client, "SELECT name, title FROM Author WHERE n = 1 UNION ALL SELECT title, name FROM Book WHERE qty <> 2",
        [("name", 25), ("title", 25)], &[[Some("Ada"), Some("Dr")], [Some("Notes"), Some("Kay")], [Some("Ada"), Some("Sir")], [None, Some("Mr")]]).await?;
    check(client, "SELECT name, name FROM Author WHERE n = 1 UNION ALL SELECT title, name FROM Book WHERE qty = 1",
        [("name", 25), ("name", 25)], &[[Some("Ada"), Some("Ada")], [Some("Notes"), Some("Kay")]]).await?;
    check(client, r#"SELECT a.n AS "Index", a.name AS title, a.title AS name FROM Author a WHERE n = 1 UNION ALL SELECT qty AS ignored, title AS name, title AS other FROM Book WHERE qty = 1"#,
        [("Index", 20), ("title", 25), ("name", 25)], &[[Some("1"), Some("Ada"), Some("Dr")], [Some("1"), Some("Notes"), Some("Notes")]]).await?;
    sql(client, "BEGIN").await?;
    check(client, "(SELECT n AS count FROM Author WHERE n = 0) UNION ALL (SELECT qty FROM Book WHERE qty = 2)", [("count", 20)], &[[Some("2")]]).await?;
    check(
        client,
        "SELECT name FROM Author WHERE n = 0 UNION SELECT title FROM Book WHERE qty = 0",
        [("name", 25)],
        &[],
    )
    .await?;
    sql(client, "ROLLBACK").await?;
    Ok(())
}

async fn equality(client: &mut TcpStream) -> Result<(), WireError> {
    let ada = [Some("Ada")];
    let pat = [Some("Pat")];
    let notes = [Some("Notes")];
    let null = [None];
    for (op, expected) in [
        (
            "UNION ALL",
            vec![ada, ada, pat, pat, null, notes, ada, ada, null],
        ),
        ("UNION", vec![ada, pat, null, notes]),
        ("INTERSECT", vec![ada, null]),
        ("EXCEPT", vec![pat]),
    ] {
        check(
            client,
            &format!("SELECT name FROM Author {op} SELECT title FROM Book"),
            [("name", 25)],
            &expected,
        )
        .await?;
    }
    check(
        client,
        "SELECT name, title FROM Author UNION SELECT title, name FROM Book",
        [("name", 25), ("title", 25)],
        &[
            [Some("Ada"), Some("Dr")],
            [Some("Pat"), Some("Ms")],
            [Some("Notes"), Some("Kay")],
            [Some("Ada"), Some("Sir")],
            [None, Some("Mr")],
        ],
    )
    .await?;
    check(
        client,
        "SELECT n FROM Author WHERE n = 2 UNION SELECT price FROM Book WHERE qty < 3",
        [("n", 701)],
        &[[Some("2.0")], [Some("1.5")]],
    )
    .await?;

    sql(
        client,
        "INSERT INTO Samples (seq, rate, wide) VALUES \
         (1, 0.1, 0.10000000149011612), (2, 0.5, 0.1), (3, NULL, NULL)",
    )
    .await?;
    let widened = [Some("0.10000000149011612")];
    check(
        client,
        "SELECT rate FROM Samples UNION ALL SELECT wide FROM Samples WHERE seq = 0",
        [("rate", 701)],
        &[widened, [Some("0.5")], null],
    )
    .await?;
    check(
        client,
        "SELECT rate FROM Samples INTERSECT SELECT wide FROM Samples",
        [("rate", 701)],
        &[widened, null],
    )
    .await?;
    check(
        client,
        "SELECT wide FROM Samples UNION SELECT rate FROM Samples",
        [("wide", 701)],
        &[widened, [Some("0.1")], [Some("0.5")], null],
    )
    .await?;
    check(
        client,
        "SELECT wide FROM Samples EXCEPT SELECT rate FROM Samples",
        [("wide", 701)],
        &[[Some("0.1")]],
    )
    .await?;
    Ok(())
}

// The ordinary row reader drops earlier DataRows when a later error arrives.
async fn error_without_rows(
    client: &mut TcpStream,
    query: &str,
    code: &str,
    message: &str,
) -> Result<(), WireError> {
    let mut body = Vec::new();
    let mut failed = false;
    loop {
        match read_message(client, &mut body).await? {
            b'D' => panic!("{query}: received a partial DataRow"),
            b'E' => {
                assert_server_error(&body, code, message, query);
                failed = true;
            }
            b'Z' => {
                assert!(failed, "{query}: expected {code} {message}");
                return Ok(());
            }
            _ => {}
        }
    }
}

async fn errors(client: &mut TcpStream) -> Result<(), WireError> {
    for query in [
        "SELECT name FROM Author WHERE nope = 1 UNION ALL SELECT title FROM Book",
        "SELECT name FROM Author EXCEPT SELECT title FROM Book WHERE nope = 1",
    ] {
        send_parse(client, query).await?;
        send_requests(client, &[(b'B', &[0; 8]), (b'E', &[0; 5]), (b'S', &[])]).await?;
        error_without_rows(
            client,
            query,
            "XX000",
            "Argument \"filter\" has invalid value {nope: {_eq: 1}}.\nIn field \"nope\": Unknown field.",
        )
        .await?;
    }
    for (query, code, message) in [
        (
            "SELECT name FROM Author WHERE n = 0 UNION ALL SELECT title, name FROM Book",
            "42601",
            "each UNION query must have the same number of columns",
        ),
        (
            "SELECT name FROM Author INTERSECT SELECT qty FROM Book",
            "42804",
            "INTERSECT types text and bigint cannot be matched",
        ),
        (
            "SELECT absent FROM Author UNION SELECT title FROM Book",
            "42703",
            r#"column "absent" does not exist"#,
        ),
        (
            "SELECT name FROM Author EXCEPT SELECT absent AS name FROM Book WHERE qty = 0",
            "42703",
            r#"column "absent" does not exist"#,
        ),
        (
            "SELECT name FROM Author UNION SELECT title FROM Missing",
            "42P01",
            r#"relation "Missing" does not exist"#,
        ),
        (
            "SELECT n FROM Author UNION SELECT COUNT(*) FROM Book",
            "0A000",
            "set operation requires SELECT",
        ),
        (
            "SELECT name FROM Author GROUP BY name UNION ALL SELECT title FROM Book",
            "0A000",
            "set operation requires SELECT",
        ),
        (
            "SELECT name FROM Author INTERSECT ALL SELECT title FROM Book",
            "42601",
            "unsupported SQL: unsupported set operator",
        ),
        (
            "SELECT name FROM Author EXCEPT ALL SELECT title FROM Book",
            "42601",
            "unsupported SQL: unsupported set operator",
        ),
    ] {
        send_describe(client, query).await?;
        error_without_rows(client, query, code, message).await?;
        for request in [(b'D', b"P\0".as_slice()), (b'E', &[0; 5])] {
            send_parse(client, query).await?;
            send_requests(client, &[(b'B', &[0; 8]), request, (b'S', &[])]).await?;
            error_without_rows(client, query, code, message).await?;
        }
    }
    Ok(())
}
