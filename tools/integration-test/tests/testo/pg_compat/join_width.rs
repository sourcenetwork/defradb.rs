use integration_test::test_case::State;
use nuclei::io::AsyncWriteExt;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use self::Request::{Bind, Describe, Query};
use super::{read_message, run_session, send_query, sql, Session, WireError};

const TEXT: u32 = 25;
const FLOAT8: u32 = 701;
const INT8: u32 = 20;

#[derive(Clone, Copy, Debug, Serialize)]
enum JoinWidth {
    Projection,
    GroupPage,
    GroupAggregates,
    Prepared,
    GroupKey,
    Errors,
}

impl Action for JoinWidth {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(self.check(edge.clone())))
            .unwrap();
    }
}

impl JoinWidth {
    async fn check(self, edge: edge::Edge) {
        match self {
            Self::Projection => check_projection(edge).await,
            Self::GroupPage => check_groups(edge).await,
            Self::GroupAggregates => check_group_aggregates(edge).await,
            Self::Prepared => check_prepared(edge).await,
            Self::GroupKey => check_group_key(edge).await,
            Self::Errors => check_errors(edge).await,
        }
    }
}

enum Request<'sql> {
    Query(&'sql str),
    Describe(&'sql str),
    Bind(&'sql str),
}

async fn exchange<const N: usize>(edge: edge::Edge, requests: [Request<'_>; N]) -> [Reply; N] {
    run_session(edge, requests.as_slice())
        .await
        .try_into()
        .unwrap()
}

impl Session for &[Request<'_>] {
    type Output = Vec<Reply>;

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        for query in [
            "CREATE TABLE People (code TEXT, name TEXT)",
            "CREATE TABLE Passes (code TEXT, price DOUBLE PRECISION, tier TEXT)",
            "CREATE TABLE Badges (code TEXT, level TEXT)",
            r#"INSERT INTO People (code, name) VALUES ('a', 'Ann'), ('b"', 'Ben'), ('c', 'Cal')"#,
            r#"INSERT INTO Passes (code, price, tier) VALUES ('b"', 1.0, ''), ('c', 1.5, 'gold')"#,
            "INSERT INTO Badges (code, level) VALUES ('a', 'new')",
        ] {
            sql(&mut client, query).await?;
        }
        let mut replies = Vec::with_capacity(self.len());
        for request in self {
            match request {
                Query(query) => send_query(&mut client, query).await?,
                Describe(query) => {
                    // Unnamed statement, no supplied parameter OIDs.
                    client.write_all(b"P").await?;
                    client
                        .write_all(&((query.len() + 8) as u32).to_be_bytes())
                        .await?;
                    client.write_all(b"\0").await?;
                    client.write_all(query.as_bytes()).await?;
                    client.write_all(b"\0\0\0D\0\0\0\x06S\0S\0\0\0\x04").await?;
                }
                Bind(value) => {
                    // Unnamed portal and statement, one text parameter, text results.
                    client.write_all(b"B").await?;
                    client
                        .write_all(&((value.len() + 16) as u32).to_be_bytes())
                        .await?;
                    client.write_all(b"\0\0\0\0\0\x01").await?;
                    client
                        .write_all(&(value.len() as u32).to_be_bytes())
                        .await?;
                    client.write_all(value.as_bytes()).await?;
                    client
                        .write_all(b"\0\0D\0\0\0\x06P\0E\0\0\0\x09\0\0\0\0\0S\0\0\0\x04")
                        .await?;
                }
            }
            let mut messages = Vec::new();
            loop {
                let mut body = Vec::new();
                let tag = read_message(&mut client, &mut body).await?;
                if tag == b'Z' {
                    break;
                }
                messages.push((tag, body));
            }
            replies.push(Reply(messages));
        }
        Ok(replies)
    }
}

#[derive(Debug)]
struct Reply(Vec<(u8, Vec<u8>)>);

impl Reply {
    fn expect_tags(&self, tags: &[u8]) {
        assert!(
            self.0.iter().map(|m| m.0).eq(tags.iter().copied()),
            "expected {tags:?}, got {self:?}"
        );
    }

    fn error(&self, tags: &[u8], code: &str, message: &str) {
        self.expect_tags(tags);
        let body = &self.0.last().unwrap().1;
        let field = |tag| {
            body.split(|&byte| byte == 0)
                .find_map(|part| part.strip_prefix(&[tag]))
        };
        assert_eq!(field(b'C'), Some(code.as_bytes()));
        assert_eq!(field(b'M'), Some(message.as_bytes()));
    }

    fn described(&self, columns: &[(&str, u32)]) {
        self.expect_tags(b"1tT");
        let params = &self.0[1].1;
        assert_eq!(&params[..2], &1u16.to_be_bytes());
        assert_eq!(&params[2..], &TEXT.to_be_bytes());
        assert!(self.rows(columns).is_empty());
    }

    fn rows(&self, columns: &[(&str, u32)]) -> Vec<Vec<Option<&str>>> {
        let mut rows = Vec::new();
        let mut described = false;
        for (tag, body) in &self.0 {
            match *tag {
                b'T' => {
                    assert!(!described);
                    assert_eq!(
                        u16::from_be_bytes(body[..2].try_into().unwrap()) as usize,
                        columns.len()
                    );
                    let mut fields = &body[2..];
                    for &(name, oid) in columns {
                        let end = fields.iter().position(|b| *b == 0).unwrap();
                        assert_eq!(&fields[..end], name.as_bytes());
                        fields = &fields[end + 1..];
                        // Table OID and attribute number precede the type OID.
                        assert_eq!(u32::from_be_bytes(fields[6..10].try_into().unwrap()), oid);
                        fields = &fields[18..];
                    }
                    assert!(fields.is_empty());
                    described = true;
                }
                b'D' => {
                    assert!(described);
                    let count = u16::from_be_bytes(body[..2].try_into().unwrap());
                    assert_eq!(count as usize, columns.len());
                    let mut fields = &body[2..];
                    let mut row = Vec::with_capacity(columns.len());
                    for _ in 0..count {
                        let len = i32::from_be_bytes(fields[..4].try_into().unwrap());
                        fields = &fields[4..];
                        row.push(if len == -1 {
                            None
                        } else {
                            let (value, rest) = fields.split_at(len.try_into().unwrap());
                            fields = rest;
                            Some(std::str::from_utf8(value).unwrap())
                        });
                    }
                    assert!(fields.is_empty());
                    rows.push(row);
                }
                b'E' => panic!("{}", String::from_utf8_lossy(body)),
                _ => {}
            }
        }
        assert!(described, "missing RowDescription: {self:?}");
        rows
    }
}

async fn check_projection(edge: edge::Edge) {
    let select = "SELECT People.name AS k, Passes.price AS v FROM People p";
    let [all, zero, past, miss, hit] = exchange(
        edge,
        [
            Query(
                "SELECT * FROM People p LEFT JOIN Passes s ON p.code = s.code \
               LEFT JOIN Badges b ON p.code = b.code",
            ),
            Query(&format!(
                "{select} LEFT JOIN Passes s ON p.code = s.code LIMIT 0"
            )),
            Query(&format!(
                "{select} LEFT JOIN Passes s ON p.code = s.code OFFSET 3"
            )),
            Query(&format!("{select} INNER JOIN Passes s ON p.name = s.code")),
            Query(&format!("{select} INNER JOIN Passes s ON p.code = s.code")),
        ],
    )
    .await;
    let mut rows = all.rows(&[
        ("_docID", TEXT),
        ("code", TEXT),
        ("name", TEXT),
        ("_docID", TEXT),
        ("code", TEXT),
        ("price", FLOAT8),
        ("tier", TEXT),
        ("_docID", TEXT),
        ("code", TEXT),
        ("level", TEXT),
    ]);
    rows.sort_unstable_by_key(|row| row[1]);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row[0].is_some()));
    assert_eq!(
        &rows[0][1..7],
        &[Some("a"), Some("Ann"), None, None, None, None]
    );
    assert!(rows[0][7].is_some());
    assert_eq!(&rows[0][8..], &[Some("a"), Some("new")]);
    for (row, code, name, price, tier) in [
        (&rows[1], "b\"", "Ben", 1.0, ""),
        (&rows[2], "c", "Cal", 1.5, "gold"),
    ] {
        assert_eq!(&row[1..3], &[Some(code), Some(name)]);
        assert!(row[3].is_some());
        assert_eq!(row[4], Some(code));
        assert_eq!(row[5].unwrap().parse::<f64>().unwrap(), price);
        assert_eq!(row[6], Some(tier));
        assert_eq!(&row[7..], &[None, None, None]);
    }
    let header = [("k", TEXT), ("v", FLOAT8)];
    for reply in [zero, past, miss] {
        assert!(reply.rows(&header).is_empty());
    }
    assert!(hit
        .rows(&header)
        .iter()
        .any(|row| row == &[Some("Cal"), Some("1.5")]));
}

async fn check_groups(edge: edge::Edge) {
    let query = "SELECT s.tier, COUNT(*) AS n FROM People p LEFT JOIN Passes s ON p.code = s.code GROUP BY s.tier";
    let [insert, all, page, zero] = exchange(edge, [
        Query(r#"INSERT INTO People (code, name) VALUES ('a', 'Ada'), ('b"', 'Bob'), ('c', 'Cat')"#),
        Query(query), Query(&format!("{query} LIMIT 1 OFFSET 2")), Query(&format!("{query} LIMIT 0")),
    ]).await;
    insert.expect_tags(b"C");
    let header = [("tier", TEXT), ("n", INT8)];
    let groups = all.rows(&header);
    let mut keys: Vec<_> = groups.iter().map(|row| row[0]).collect();
    keys.sort_unstable();
    assert_eq!(keys, [None, Some(""), Some("gold")]);
    assert!(groups.iter().all(|row| row[1] == Some("2")));
    assert_eq!(page.rows(&header), &groups[2..3]);
    assert!(zero.rows(&header).is_empty());
}

async fn check_group_aggregates(edge: edge::Edge) {
    let query =
        "SELECT COUNT(*) AS n, p.tier AS bucket, COUNT(s.score) AS scored, AVG(s.score) AS mean, \
        SUM(s.score) AS total, MAX(s.score) AS high, MIN(s.score) AS low \
        FROM Scores s INNER JOIN Passes p ON s.code = p.code GROUP BY p.tier";
    let [create, pass, insert, describe, execute] = exchange(
        edge,
        [
            Query("CREATE TABLE Scores (code TEXT, score INT)"),
            Query("INSERT INTO Passes (code, price, tier) VALUES ('d', 2.0, 'none')"),
            Query(
                "INSERT INTO Scores (code, score) VALUES ('b\"', 4), ('b\"', 9), ('c', 17), ('d', NULL)",
            ),
            Describe(&format!("{query} LIMIT $1")),
            Query(query),
        ],
    )
    .await;
    create.expect_tags(b"C");
    pass.expect_tags(b"C");
    insert.expect_tags(b"C");
    let header = [
        ("n", INT8),
        ("bucket", TEXT),
        ("scored", INT8),
        ("mean", FLOAT8),
        ("total", INT8),
        ("high", INT8),
        ("low", INT8),
    ];
    describe.described(&header);
    let mut rows = execute.rows(&header);
    rows.sort_unstable_by(|left, right| left[1].cmp(&right[1]));
    assert_eq!(
        rows,
        [
            [
                Some("2"),
                Some(""),
                Some("2"),
                Some("6.5"),
                Some("13"),
                Some("9"),
                Some("4"),
            ],
            [
                Some("1"),
                Some("gold"),
                Some("1"),
                Some("17.0"),
                Some("17"),
                Some("17"),
                Some("17"),
            ],
            [Some("1"), Some("none"), Some("0"), None, None, None, None,],
        ]
    );
}

async fn check_prepared(edge: edge::Edge) {
    let [statement, portal] = exchange(edge, [
        Describe("SELECT p.name, s.price FROM People p LEFT JOIN Passes s ON p.code = s.code LIMIT $1"),
        Bind("0"),
    ]).await;
    let header = [("name", TEXT), ("price", FLOAT8)];
    statement.described(&header);
    portal.expect_tags(b"2TC");
    assert!(portal.rows(&header).is_empty());
}

async fn check_group_key(edge: edge::Edge) {
    let [statement, portal, shared, ungrouped] = exchange(
        edge,
        [
            Describe(
                "SELECT s.price AS bucket, COUNT(*) AS n FROM People p LEFT JOIN Passes s \
                  ON p.code = s.code GROUP BY s.price LIMIT $1",
            ),
            Bind("3"),
            Query(
                "SELECT s.code, COUNT(*) AS n FROM People p LEFT JOIN Passes s \
               ON p.code = s.code GROUP BY s.code",
            ),
            Query(
                "SELECT p.code, s.code, COUNT(*) AS n FROM People p LEFT JOIN Passes s \
               ON p.code = s.code GROUP BY s.code",
            ),
        ],
    )
    .await;
    let header = [("bucket", FLOAT8), ("n", INT8)];
    statement.described(&header);
    portal.expect_tags(b"2TDDDC");
    let mut groups = portal.rows(&header);
    groups.sort_unstable();
    assert!(groups.iter().all(|row| row[1] == Some("1")));
    let prices: Vec<_> = groups
        .iter()
        .map(|row| row[0].map(|v| v.parse::<f64>().unwrap()))
        .collect();
    assert_eq!(prices, [None, Some(1.0), Some(1.5)]);
    let mut codes = shared.rows(&[("code", TEXT), ("n", INT8)]);
    codes.sort_unstable();
    assert_eq!(
        codes,
        [
            [None, Some("1")],
            [Some("b\""), Some("1")],
            [Some("c"), Some("1")]
        ]
    );
    ungrouped.error(
        b"E",
        "42803",
        r#"column "code" must appear in the GROUP BY clause or be used in an aggregate function"#,
    );
}

async fn check_errors(edge: edge::Edge) {
    let invalid = "SELECT s.nonexistent FROM People p LEFT JOIN Passes s ON p.code = s.code";
    let missing =
        "SELECT n.x, COUNT(*) FROM People p LEFT JOIN Nope n ON p.code = n.x GROUP BY n.x";
    let [normal, zero, create, insert, nulls, ambiguous, field, relation, execute] = exchange(
        edge,
        [
            Query(invalid),
            Query(&format!("{invalid} LIMIT 0")),
            Query("CREATE TABLE NoCodes (code TEXT, name TEXT)"),
            Query("INSERT INTO NoCodes (name) VALUES ('Ann'), ('Ben')"),
            Query(
                "SELECT p.name, s.nonexistent FROM NoCodes p LEFT JOIN Passes s ON p.code = s.code",
            ),
            Query("SELECT People.code AS c FROM People p LEFT JOIN People q ON p.code = q.code"),
            Describe(&format!("{invalid} LIMIT $1")),
            Describe(missing),
            Query(missing),
        ],
    )
    .await;
    create.expect_tags(b"C");
    insert.expect_tags(b"C");
    let unknown = r#"Cannot query field "nonexistent" on type "Passes"."#;
    for reply in [normal, zero, nulls] {
        reply.error(b"E", "XX000", unknown);
    }
    field.error(b"1E", "XX000", unknown);
    ambiguous.error(
        b"E",
        "42702",
        r#"column reference "People.code" is ambiguous"#,
    );
    let absent = r#"relation "Nope" does not exist"#;
    relation.error(b"1E", "42P01", absent);
    execute.error(b"E", "42P01", absent);
}

fn run(action: JoinWidth) {
    testo::action::execute::<State, JoinWidth, JoinWidth>(
        State::default(),
        &[ActionInstance::Sync(action)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_left_join_miss_keeps_the_next_tables_columns_in_place() {
    run(JoinWidth::Projection);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.group_page")]
fn a_join_page_counts_the_whole_third_group() {
    run(JoinWidth::GroupPage);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.aggregates")]
fn grouped_join_aggregates_use_matched_values_in_select_order() {
    run(JoinWidth::GroupAggregates);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_prepared_join_describes_and_executes_an_empty_page() {
    run(JoinWidth::Prepared);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.group_page")]
fn a_grouped_join_describes_and_counts_the_qualified_key() {
    run(JoinWidth::GroupKey);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn join_errors_do_not_depend_on_reading_rows() {
    run(JoinWidth::Errors);
}
