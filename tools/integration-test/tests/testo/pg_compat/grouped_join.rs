use chrono::DateTime;
use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::{assert_error, Response};

mod equality;
mod memory;
mod nulls;
mod numbers;
mod snapshot;

#[derive(Clone, Debug, Serialize)]
enum GroupedJoin {
    Aggregates,
    TypedKeys,
    NamesAndPages,
    Binding,
    Refusals,
    SingleTableEscape,
}

impl Action for GroupedJoin {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::Aggregates => aggregates(state),
            Self::TypedKeys => typed_keys(state),
            Self::NamesAndPages => names_and_pages(state),
            Self::Binding => binding(state),
            Self::Refusals => refusals(state),
            Self::SingleTableEscape => single_table_escape(state),
        }
    }
}

fn run<Q, const N: usize>(
    state: &mut State,
    setup: &[&'static str],
    queries: Q,
    descriptions: [&'static str; N],
) -> std::vec::IntoIter<Response>
where
    Q: IntoIterator<Item = &'static str>,
{
    let queries: Vec<_> = setup.iter().copied().chain(queries).collect();
    let edge = edge::testing::edge();
    let runner = edge.clone();
    let responses = state
        .block_on(edge.spawn(async move {
            super::run_session(runner, (queries.as_slice(), descriptions.as_slice())).await
        }))
        .unwrap();
    let mut responses = responses.into_iter();
    for statement in setup {
        responses
            .next()
            .unwrap()
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }
    responses
}

const SCHEMA: [&str; 2] = [
    "CREATE TABLE Teams (team TEXT, bucket TEXT, points INTEGER)",
    "CREATE TABLE Scores (team TEXT, points INTEGER, division TEXT, active BOOLEAN, details JSONB, payload BYTEA, at TIMESTAMP WITH TIME ZONE)",
];

const TEAMS: [&str; 4] = [
    SCHEMA[0],
    SCHEMA[1],
    "INSERT INTO Teams (team, bucket, points) VALUES ('a', 'north', 1), ('b', 'south', 2), ('d', 'empty', 3)",
    "INSERT INTO Scores (team, points, division) VALUES ('a', 4, 'north'), ('a', 9, 'south'), ('b', 17, 'north'), ('c', 23, 'other')",
];

struct BoundPages;

impl super::Session for BoundPages {
    type Output = ();

    async fn exchange(
        self,
        mut client: super::TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<(), super::WireError> {
        for sql in TEAMS {
            super::send_query(&mut client, sql).await?;
            super::read_rows(&mut client).await?;
        }
        let sql = "SELECT s.points FROM Teams t JOIN Scores s ON t.team = s.team";
        super::send_query(&mut client, sql).await?;
        let plain = super::read_rows(&mut client).await?;
        assert_eq!(plain.rows.len(), 3);
        for query in [
            format!("({sql}) LIMIT $1::bigint OFFSET CAST($2 AS integer)"),
            format!("{sql} LIMIT +$1 OFFSET +($2)"),
            format!("({sql}) LIMIT +$1::bigint OFFSET + +($2::smallint)"),
            format!("{sql} LIMIT + +$1 OFFSET (+$2)::integer"),
        ] {
            super::send_describe(&mut client, &query).await?;
            assert_eq!(super::read_rows(&mut client).await?.fields, plain.fields);
            // Rebind the same statement with two NULLs, then two text integers.
            for (bind, expected) in [
                (
                    b"\0\0\0\0\0\x02\xff\xff\xff\xff\xff\xff\xff\xff\0\0".as_slice(),
                    &plain.rows[..],
                ),
                (
                    b"\0\0\0\0\0\x02\0\0\0\x011\0\0\0\x011\0\0".as_slice(),
                    &plain.rows[1..2],
                ),
            ] {
                super::prepared::send_requests(
                    &mut client,
                    &[(b'B', bind), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', &[])],
                )
                .await?;
                let page = super::read_rows(&mut client).await?;
                assert_eq!(page.fields, plain.fields);
                assert_eq!(page.rows, expected);
            }
        }
        let query = format!("({sql} LIMIT -$1) OFFSET +(-$1)::bigint");
        super::send_describe(&mut client, &query).await?;
        assert_eq!(super::read_rows(&mut client).await?.fields, plain.fields);
        let null = b"\0\0\0\0\0\x01\xff\xff\xff\xff\0\0";
        super::prepared::send_requests(
            &mut client,
            &[(b'B', null), (b'D', b"P\0"), (b'E', &[0; 5]), (b'S', &[])],
        )
        .await?;
        let page = super::read_rows(&mut client).await?;
        assert_eq!(page.fields, plain.fields);
        assert_eq!(page.rows, plain.rows);

        let overflow = b"\0\0\0\0\0\x01\0\0\0\x0540000\0\0".as_slice();
        let negative = b"\0\0\0\0\0\x01\0\0\0\x02-1\0\0".as_slice();
        let positive = b"\0\0\0\0\0\x01\0\0\0\x011\0\0".as_slice();
        for (page, bind, message) in [
            (
                "LIMIT $1::smallint",
                overflow,
                "unsupported SQL: invalid LIMIT/OFFSET: 40000::SMALLINT",
            ),
            (
                "LIMIT +$1::smallint",
                overflow,
                "unsupported SQL: invalid LIMIT/OFFSET: +40000::SMALLINT",
            ),
            (
                "LIMIT +$1",
                negative,
                "unsupported SQL: unsupported LIMIT/OFFSET expression: +-1",
            ),
            (
                "OFFSET -$1",
                positive,
                "unsupported SQL: unsupported LIMIT/OFFSET expression: -1",
            ),
        ] {
            let query = format!("({sql}) {page}");
            // Check Execute independently: a failed portal Describe skips it until Sync.
            for request in [(b'D', b"P\0".as_slice()), (b'E', &[0; 5])] {
                super::send_parse(&mut client, &query).await?;
                super::prepared::send_requests(&mut client, &[(b'B', bind), request, (b'S', &[])])
                    .await?;
                assert_error(
                    super::read_rows(&mut client).await,
                    &query,
                    "42601",
                    message,
                );
            }
        }
        Ok(())
    }
}

fn names_and_pages(state: &mut State) {
    let cases = [
        ("WITH c AS (SELECT 1 AS one) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team", None),
        ("WITH c AS (VALUES (1)) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team", None),
        ("WITH c AS ((SELECT 1)) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team", None),
        ("WITH c AS (SELECT 1 UNION SELECT 2) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team", None),
        ("SELECT COUNT(*) AS N FROM Teams t JOIN Scores s ON t.team = s.team", Some("n")),
        (r#"SELECT COUNT(*) AS "N" FROM Teams t JOIN Scores s ON t.team = s.team"#, Some("N")),
        ("SELECT COUNT(*) AS N FROM Teams", Some("N")),
        (r#"SELECT COUNT(*) AS "N" FROM Teams"#, Some("N")),
    ];
    let described = cases.map(|(query, _)| query);
    // Described only: its $1 and $2 have no values to run it with.
    let bound = "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team LIMIT $1::bigint) OFFSET CAST($2 AS integer)";
    let mut descriptions = [bound; 9];
    descriptions[..8].copy_from_slice(&described);
    let mut results = run(
        state,
        &TEAMS,
        [
            "SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
            "SELECT t.team FROM Teams t JOIN Scores s ON (((t.team)) = (s.team))",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT NULL OFFSET NULL",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT NULL::bigint OFFSET CAST(NULL AS bigint)",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT NULL::smallint OFFSET NULL::integer",
            "SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team LIMIT NULL::int2 OFFSET NULL::int4",
            "SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team LIMIT NULL::int OFFSET NULL::int8",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT ((NULL)) OFFSET (NULL)",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT 32767::smallint",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT 2147483647::integer",
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT 9223372036854775807::bigint",
            "SELECT T.team FROM Teams T JOIN Scores S ON t.team = S.team",
            "SELECT Teams.*, Scores.team FROM Teams JOIN Scores ON Teams.team = Scores.team",
            r#"SELECT PUBLIC.Teams.*, public.Scores.team FROM public.Teams JOIN "public".Scores ON Teams.team = Scores.team"#,
            "SELECT t.team AS JoinLabel, COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY joinLABEL",
            r#"SELECT t.team AS "JoinLabel", COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY "JoinLabel""#,
            "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT (0)",
        ].into_iter().chain(described),
        descriptions,
    );
    let mut next = || {
        let mut result = results.next().unwrap().unwrap();
        result.rows.sort_unstable();
        result
    };
    let plain = next();
    assert_eq!(
        plain.rows,
        ["a", "a", "b"].map(|team| [Some(team.to_owned())])
    );
    for _ in 0..11 {
        let page = next();
        assert_eq!(page.fields, plain.fields);
        assert_eq!(page.rows, plain.rows);
    }
    let wildcard = next();
    let qualified = next();
    assert_eq!(qualified.fields, wildcard.fields);
    assert_eq!(qualified.rows, wildcard.rows);
    assert_eq!(qualified.rows.len(), 3);
    for grouped in [next(), next()] {
        assert_eq!(
            grouped.rows,
            [["a", "2"], ["b", "1"]].map(|row| row.map(|v| Some(v.to_owned())))
        );
    }
    assert!(next().rows.is_empty());
    for describe in [false, true] {
        for (query, alias) in cases {
            let result = next();
            if let Some(label) = alias {
                assert_eq!(result.fields[0].0, label, "{query}, describe={describe}");
            } else {
                assert_eq!(result.fields, plain.fields, "{query}, describe={describe}");
                if !describe {
                    assert_eq!(result.rows, plain.rows, "{query}, describe={describe}");
                }
            }
        }
    }
    assert_eq!(next().fields, plain.fields, "{bound}");
    let edge = edge::testing::edge();
    state
        .block_on(edge.spawn(super::run_session(edge.clone(), BoundPages)))
        .unwrap();
}

fn aggregates(state: &mut State) {
    let nested = "SELECT SUM((s.points)), SUM(((t.points))) AS base, COUNT(DISTINCT ((division))), COUNT(*) \
                  FROM Teams t JOIN Scores s ON t.team = s.team";
    let mut responses = run(state, &TEAMS, [
            "SELECT t.bucket, COUNT(*), COUNT(s.points), SUM(s.points), AVG(s.points), \
             MIN(s.points), MAX(s.points) FROM Teams t JOIN Scores s ON t.team = s.team \
             GROUP BY t.bucket",
            "SELECT SUM(s.points) AS total, t.team AS club, COUNT(*) AS n, COUNT(s.points) AS present, \
             AVG(s.points) AS mean, MIN(s.points) AS low, MAX(s.points) AS high, SUM(t.points) AS base \
             FROM Teams t LEFT JOIN Scores s ON t.team = s.team WHERE t.team = 'd' GROUP BY club",
            "SELECT t.team AS club, COUNT(*) AS n, SUM(s.points) AS total FROM Teams t JOIN Scores s \
             ON t.team = s.team WHERE s.points > 5 GROUP BY club",
            "SELECT t.team AS club, COUNT(*) AS n, SUM(s.points) AS total FROM Teams t JOIN Scores s \
             ON t.team = s.team WHERE s.points > 5 GROUP BY club LIMIT 1 OFFSET 1",
            "SELECT COUNT(*) AS n, SUM(s.points) AS total FROM Teams t JOIN Scores s ON t.team = s.team WHERE t.team = 'd'",
            "SELECT s.division FROM Teams t LEFT JOIN Scores s ON t.team = s.team GROUP BY s.division",
            nested,
        ], [
            nested,
            "SELECT t.team AS club, COUNT(*) AS n, SUM(s.points) AS total FROM Teams t JOIN Scores s \
             ON t.team = s.team WHERE t.team = $1 GROUP BY club LIMIT $2 OFFSET $3",
        ]);
    let mut rows = responses.next().unwrap().unwrap().rows;
    rows.sort_unstable();
    assert_eq!(rows.len(), 2);
    for (row, expected) in rows.iter().zip([
        ["north", "2", "2", "13", "6.5", "4", "9"],
        ["south", "1", "1", "17", "17.0", "17", "17"],
    ]) {
        assert_eq!(row.len(), expected.len());
        for (field, value) in row.iter().zip(expected) {
            assert_eq!(field.as_deref(), Some(value));
        }
    }
    let left = responses.next().unwrap().unwrap();
    assert_eq!(
        left.fields,
        [
            ("total", 20),
            ("club", 25),
            ("n", 20),
            ("present", 20),
            ("mean", 701),
            ("low", 20),
            ("high", 20),
            ("base", 20)
        ]
        .map(|(name, oid)| (name.to_owned(), oid))
    );
    assert_eq!(
        left.rows,
        [[
            None,
            Some("d"),
            Some("1"),
            Some("0"),
            None,
            None,
            None,
            Some("3")
        ]
        .map(|value| value.map(str::to_owned))]
    );
    let filtered = responses.next().unwrap().unwrap();
    let page = responses.next().unwrap().unwrap();
    assert_eq!(page.rows, filtered.rows[1..2]);
    let mut rows = filtered.rows;
    rows.sort_unstable();
    assert_eq!(
        rows,
        [["a", "1", "9"], ["b", "1", "17"]].map(|row| row.map(|v| Some(v.to_owned())))
    );
    assert_eq!(
        responses.next().unwrap().unwrap().rows,
        [[Some("0".to_owned()), None]]
    );
    let mut divisions = responses.next().unwrap().unwrap().rows;
    divisions.sort_unstable();
    assert_eq!(
        divisions,
        [
            [None],
            [Some("north".to_owned())],
            [Some("south".to_owned())]
        ]
    );
    let totals = responses.next().unwrap().unwrap();
    assert_eq!(
        totals.rows,
        [["30", "4", "2", "3"].map(|value| Some(value.to_owned()))]
    );
    assert_eq!(
        totals.fields,
        ["sum_points", "base", "count", "count"].map(|name| (name.to_owned(), 20))
    );
    assert_eq!(responses.next().unwrap().unwrap().fields, totals.fields);
    let described = responses.next().unwrap().unwrap();
    assert_eq!(described.fields, filtered.fields);
    assert_eq!(
        described.fields,
        [
            ("club".to_owned(), 25),
            ("n".to_owned(), 20),
            ("total".to_owned(), 20)
        ]
    );
}

fn typed_keys(state: &mut State) {
    let mut responses = run(state, &[
        "CREATE TABLE Teams (team TEXT)",
        "CREATE TABLE Readings (team TEXT, seq INTEGER, rate DOUBLE PRECISION, amount DOUBLE PRECISION, stamp TIMESTAMP WITH TIME ZONE)",
        "INSERT INTO Teams (team) VALUES ('a')",
        "INSERT INTO Readings (team, seq, rate, amount, stamp) VALUES \
         ('a', 1, 0.0, 1e308, '2020-01-01T00:00:00Z'), \
         ('a', 2, -0.0, 1e308, '2020-01-01T01:00:00+01:00'), \
         ('a', 3, 2.5, 1.0, '2020-01-01T00:30:00Z')",
    ], [
        "SELECT COUNT(*) AS n, COUNT(DISTINCT r.rate) AS d, AVG(r.amount) AS mean \
         FROM Teams t JOIN Readings r ON t.team = r.team WHERE r.seq < 3 GROUP BY r.rate",
        "SELECT r.stamp AS moment, COUNT(*) AS n FROM Teams t JOIN Readings r ON t.team = r.team \
         WHERE r.seq < 3 GROUP BY moment",
        "SELECT COUNT(DISTINCT r.stamp) AS instants, COUNT(DISTINCT r.rate) AS rates, SUM(r.rate) AS total \
         FROM Teams t JOIN Readings r ON t.team = r.team",
        "SELECT MIN(r.stamp) AS low, MAX(r.stamp) AS high FROM Teams t JOIN Readings r \
         ON t.team = r.team WHERE r.seq > 1",
    ], []);
    let zeros = responses.next().unwrap().unwrap();
    assert_eq!(
        zeros.fields,
        [("n", 20), ("d", 20), ("mean", 701)].map(|(n, oid)| (n.to_owned(), oid))
    );
    assert_eq!(zeros.rows.len(), 1);
    assert_eq!(zeros.rows[0][0].as_deref(), Some("2"));
    assert_eq!(zeros.rows[0][1].as_deref(), Some("1"));
    assert_eq!(
        zeros.rows[0][2].as_deref().unwrap().parse::<f64>().unwrap(),
        1e308
    );

    let instant = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
    let midnight = instant("2020-01-01T00:00:00Z");
    let grouped = responses.next().unwrap().unwrap();
    assert_eq!(
        grouped.fields,
        [("moment".to_owned(), 1184), ("n".to_owned(), 20)]
    );
    assert_eq!(grouped.rows.len(), 1);
    assert_eq!(instant(grouped.rows[0][0].as_deref().unwrap()), midnight);
    assert_eq!(grouped.rows[0][1].as_deref(), Some("2"));

    let distinct = responses.next().unwrap().unwrap();
    assert_eq!(
        distinct.fields,
        [("instants", 20), ("rates", 20), ("total", 701)].map(|(n, oid)| (n.to_owned(), oid))
    );
    assert_eq!(
        distinct.rows,
        [["2", "2", "2.5"].map(|v| Some(v.to_owned()))]
    );

    // The later instant sorts before the earlier one as printed.
    let extrema = responses.next().unwrap().unwrap();
    assert_eq!(
        extrema.fields,
        [("low".to_owned(), 1184), ("high".to_owned(), 1184)]
    );
    assert_eq!(extrema.rows.len(), 1);
    assert_eq!(instant(extrema.rows[0][0].as_deref().unwrap()), midnight);
    assert_eq!(
        instant(extrema.rows[0][1].as_deref().unwrap()),
        instant("2020-01-01T00:30:00Z")
    );
}

fn binding(state: &mut State) {
    let mut responses = run(state, &TEAMS, [
        "SELECT t.bucket AS label, SUM(s.points) AS bucket FROM Teams t JOIN Scores s \
         ON t.team = s.team GROUP BY bucket",
        "SELECT COUNT(*) AS division FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY division",
        "SELECT t.team, s.points FROM Teams t JOIN Scores s ON division = bucket \
         WHERE t.points = 1 AND s.points > 5",
        "SELECT t.points AS base, s.points AS score FROM Teams t LEFT JOIN Scores s \
         ON t.team = s.team WHERE t.team = 'd'",
        "SELECT s.* FROM Teams t JOIN Scores s ON t.team = s.team",
        "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT 0",
        "(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET 1",
        "(SELECT s.points FROM Teams t JOIN Scores s ON t.team = s.team LIMIT 2 OFFSET 1) LIMIT 5 OFFSET 1",
        "(SELECT s.points FROM Teams t JOIN Scores s ON t.team = s.team LIMIT 1) LIMIT 5 OFFSET 1",
        "SELECT * FROM Teams LEFT JOIN Scores ON Teams.team = Scores.team \
         LEFT JOIN Scores ON Teams.bucket = Scores.team WHERE Teams.team = 'b'",
    ], [
        "SELECT t.points AS base, s.points AS score FROM Teams t LEFT JOIN Scores s \
         ON t.team = s.team WHERE t.team = $1",
    ]);
    let mut rows = responses.next().unwrap().unwrap().rows;
    rows.sort_unstable();
    assert_eq!(
        rows,
        [["north", "13"], ["south", "17"]].map(|row| row.map(|v| Some(v.to_owned())))
    );
    let mut counts = responses.next().unwrap().unwrap().rows;
    counts.sort_unstable();
    assert_eq!(counts, [[Some("1".to_owned())], [Some("2".to_owned())]]);
    assert_eq!(
        responses.next().unwrap().unwrap().rows,
        [[Some("a".to_owned()), Some("17".to_owned())]]
    );
    let left = responses.next().unwrap().unwrap();
    assert_eq!(left.rows, [[Some("3".to_owned()), None]]);
    assert_eq!(
        left.fields,
        [("base".to_owned(), 20), ("score".to_owned(), 20)]
    );
    let wildcard = responses.next().unwrap().unwrap();
    assert_eq!(wildcard.rows.len(), 3);
    assert!(wildcard
        .rows
        .iter()
        .all(|row| row.len() == wildcard.fields.len()));
    let team = wildcard
        .fields
        .iter()
        .position(|(name, _)| name == "team")
        .unwrap();
    let empty = responses.next().unwrap().unwrap();
    let page = responses.next().unwrap().unwrap();
    assert_eq!(empty.fields, [("team".to_owned(), 25)]);
    assert_eq!(page.fields, empty.fields);
    assert!(empty.rows.is_empty());
    assert_eq!(page.rows.len(), 2);
    for (row, joined) in page.rows.iter().zip(&wildcard.rows[1..]) {
        assert_eq!(row[0], joined[team]);
    }
    let points = wildcard
        .fields
        .iter()
        .position(|(name, _)| name == "points")
        .unwrap();
    let nested = responses.next().unwrap().unwrap();
    assert_eq!(nested.rows, [[wildcard.rows[2][points].clone()]]);
    assert!(responses.next().unwrap().unwrap().rows.is_empty());

    let repeated = responses.next().unwrap().unwrap();
    let width = wildcard.fields.len();
    assert_eq!(repeated.fields.len(), 4 + 2 * width);
    assert_eq!(repeated.fields[4..4 + width], wildcard.fields);
    assert_eq!(repeated.fields[4 + width..], wildcard.fields);
    assert_eq!(repeated.rows.len(), 1);
    let row = &repeated.rows[0];
    assert_eq!(row.len(), repeated.fields.len());
    assert_eq!(row[4 + points].as_deref(), Some("17"));
    assert!(row[4 + width..].iter().all(Option::is_none));
    assert_eq!(responses.next().unwrap().unwrap().fields, left.fields);
}

fn refusals(state: &mut State) {
    let queries = [
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY public.Scores.missing",
         "42703", "column \"public.Scores.missing\" does not exist"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team WHERE public.Scores.missing = 1",
         "42703", "column \"public.Scores.missing\" does not exist"),
        ("SELECT COUNT(*) AS JoinLabel FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY joinlabel",
         "42803", "aggregate functions are not allowed in GROUP BY"),
        ("SELECT t.team AS \"JoinLabel\" FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY joinlabel",
         "42703", "column \"joinlabel\" does not exist"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team WHERE s.division LIKE 'a!_%' ESCAPE '!'",
         "42601", "unsupported SQL: ESCAPE on LIKE or ILIKE"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team WHERE s.division NOT ILIKE 'a!_%' ESCAPE '!'",
         "42601", "unsupported SQL: ESCAPE on LIKE or ILIKE"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.bucket = bucket",
         "42601", "unsupported SQL: JOIN ON requires equality between keys of the new and a prior input"),
        ("SELECT COUNT(*) AS n FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY t.team ORDER BY n DESC LIMIT 1",
         "42601", "unsupported SQL: ORDER BY with JOIN"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY t.team HAVING COUNT(*) > 1",
         "42601", "unsupported SQL: HAVING with JOIN"),
        ("SELECT DISTINCT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: DISTINCT on a JOIN is not supported"),
        ("SELECT t.team, COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY ALL",
         "42601", "unsupported SQL: GROUP BY ALL with JOIN"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team FETCH FIRST 1 ROW ONLY",
         "42601", "unsupported SQL: FETCH with JOIN"),
        ("SELECT SUM(s.points) FILTER (WHERE s.points > 1) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: unsupported JOIN aggregate: SUM(s.points) FILTER (WHERE s.points > 1)"),
        ("SELECT SUM(s.points) OVER () FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: unsupported JOIN aggregate: SUM(s.points) OVER ()"),
        ("SELECT COUNT(ALL *) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: unsupported JOIN aggregate: COUNT(ALL *)"),
        ("SELECT s.* FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY t.team",
         "42803", "column \"_docID\" must appear in the GROUP BY clause or be used in an aggregate function"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team <> s.team",
         "42601", "unsupported SQL: only simple ON conditions supported"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team WHERE t.points > 2 OR s.points > 10",
         "42601", "unsupported SQL: JOIN predicate must identify one input"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT -1",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: -1"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET -1",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: -1"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) ORDER BY team",
         "42601", "unsupported SQL: ORDER BY or FETCH with parenthesized JOIN"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) FETCH FIRST 1 ROW ONLY",
         "42601", "unsupported SQL: ORDER BY or FETCH with parenthesized JOIN"),
        ("SELECT COUNT(*) FROM Teams t, Scores s JOIN Scores r ON s.team = r.team",
         "42601", "unsupported SQL: exactly one FROM table is required"),
        ("SELECT t.team FROM Teams t JOIN Scores t ON t.team = t.team",
         "42712", "table name \"t\" specified more than once"),
        ("SELECT team FROM Teams UNION SELECT t.team FROM Teams t JOIN Scores t ON t.team = t.team",
         "0A000", "set operation requires SELECT"),
        ("SELECT z.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42P01", "missing FROM-clause entry for table \"z\""),
        ("SELECT MIN(s.active) AS bad FROM Teams t JOIN Scores s ON t.team = s.team",
         "42883", "bad requires an orderable column"),
        ("SELECT MAX(s.details) AS bad FROM Teams t JOIN Scores s ON t.team = s.team",
         "42883", "bad requires an orderable column"),
        ("SELECT MIN(s.payload) AS bad FROM Teams t JOIN Scores s ON t.team = s.team",
         "42883", "bad requires an orderable column"),
    ];
    // Both execution and Describe must bind these, even with an empty left side.
    let bound = [
        ("SELECT t.team FROM Rankings t JOIN Scores s ON t.team = s.team WHERE t.points = 'text' AND s.points = 'bad' LIMIT 0",
         "42601", "unsupported SQL: invalid integer: bad"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT NULL::text",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: NULL::TEXT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET NULL::text",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: NULL::TEXT"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team LIMIT NULL::text",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: NULL::TEXT"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team OFFSET NULL::text",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: NULL::TEXT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT (40000::bigint)::smallint",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: (40000::BIGINT)::SMALLINT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET ((40000::bigint)::smallint)::integer",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: ((40000::BIGINT)::SMALLINT)::INTEGER"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT (32768::smallint)::bigint",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: (32768::SMALLINT)::BIGINT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET 2147483648::integer",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: 2147483648::INTEGER"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT 9223372036854775808::bigint",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: 9223372036854775808::BIGINT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT col::int",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: col::INT"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) LIMIT (-1)::bigint",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: (-1)::BIGINT"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team LIMIT + +-1",
         "42601", "unsupported SQL: unsupported LIMIT/OFFSET expression: ++-1"),
        ("(SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team) OFFSET +40000::smallint",
         "42601", "unsupported SQL: invalid LIMIT/OFFSET: +40000::SMALLINT"),
        ("WITH c AS (SELECT 1) SELECT t.team FROM Teams t JOIN Scores s ON",
         "42601", "SQL parse error: sql parser error: Expected: an expression, found: EOF"),
        ("SELECT t.team FROM Teams(1) t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: only simple table references in JOIN"),
        ("SELECT t.team FROM Teams t JOIN Scores(1) s ON t.team = s.team",
         "42601", "unsupported SQL: only simple table references in JOIN"),
        ("SELECT z.* FROM Teams t JOIN Scores s ON t.team = s.team",
         "42P01", "relation \"z\" does not exist"),
        ("SELECT a.team FROM Teams a JOIN Scores A ON a.team = A.team",
         "42712", "table name \"a\" specified more than once"),
        ("SELECT A.* FROM Teams \"A\" JOIN Scores s ON \"A\".team = s.team",
         "42P01", "relation \"A\" does not exist"),
        ("SELECT * FROM db.public.Teams JOIN Scores ON Teams.team = Scores.team",
         "42P01", "relation \"db.public.Teams\" does not exist"),
        ("SELECT * FROM Teams JOIN db.public.Scores ON Teams.team = Scores.team",
         "42P01", "relation \"db.public.Scores\" does not exist"),
        ("SELECT * FROM MissingSchema.Teams JOIN Scores ON Teams.team = Scores.team",
         "42P01", "relation \"MissingSchema.Teams\" does not exist"),
        ("SELECT * FROM Teams t JOIN \"Public\".Scores s ON t.team = s.team",
         "42P01", "relation \"Public.Scores\" does not exist"),
        ("SELECT MissingSchema.Teams.* FROM Teams JOIN Scores ON Teams.team = Scores.team",
         "42P01", "relation \"MissingSchema.Teams\" does not exist"),
        ("SELECT Teams.team FROM Teams JOIN Scores ON Teams.team = MissingSchema.Scores.team",
         "42P01", "missing FROM-clause entry for table \"MissingSchema.Scores\""),
        ("SELECT t.team FROM Teams t LEFT JOIN Scores s ON t.points = s.team LIMIT 0",
         "42883", "operator does not exist: bigint = text"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.at",
         "42883", "operator does not exist: text = timestamp with time zone"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON s.active = t.team",
         "42883", "operator does not exist: boolean = text"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON s.details = t.team",
         "42883", "operator does not exist: jsonb = text"),
        ("SELECT t.team FROM Teams t, Scores s",
         "42601", "unsupported SQL: exactly one FROM table is required"),
        ("SELECT t.team INTO saved FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: SELECT INTO with JOIN"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team QUALIFY t.points > 1",
         "42601", "unsupported SQL: QUALIFY with JOIN"),
        ("SELECT t.team FROM Teams t TABLESAMPLE SYSTEM (10) JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: TABLESAMPLE with JOIN"),
        ("SELECT t.team FROM Teams t JOIN Scores AS s(a, b) ON t.team = s.team",
         "42601", "unsupported SQL: alias column list with JOIN"),
        ("SELECT COUNT(division) AS x, COUNT(s.division) AS x FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY x",
         "42803", "aggregate functions are not allowed in GROUP BY"),
        ("SELECT COUNT(division) AS x, COUNT(DISTINCT s.division) AS x FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY x",
         "42702", "GROUP BY \"x\" is ambiguous"),
        ("SELECT points FROM Teams UNION SELECT s.points FROM Teams t JOIN Scores s ON t.team <> s.team",
         "0A000", "set operation requires SELECT"),
        ("SELECT s.points FROM Teams t JOIN Scores s ON t.team <> s.team UNION SELECT points FROM Teams",
         "0A000", "set operation requires SELECT"),
        ("SELECT COUNT(*) AS x, COUNT(s.points) AS x FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY x",
         "42702", "GROUP BY \"x\" is ambiguous"),
        ("SELECT SUM(s.points) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY sum_points",
         "42703", "column \"sum_points\" does not exist"),
        ("SELECT points AS p FROM Teams UNION SELECT s.points FROM Teams t JOIN Scores s ON t.team = s.team",
         "0A000", "set operation requires SELECT"),
        ("SELECT s.points FROM Teams t JOIN Scores s ON t.team = s.team UNION SELECT points FROM Teams",
         "0A000", "set operation requires SELECT"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.bogus",
         "42703", "column \"s.bogus\" does not exist"),
        ("WITH c AS (TABLE public.Teams) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: WITH with JOIN"),
        ("WITH c AS (UPDATE Teams SET team = 'x' RETURNING team) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: WITH with JOIN"),
        ("WITH c AS ((UPDATE Teams SET team = 'x' RETURNING team)) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: WITH with JOIN"),
        ("WITH Teams AS (SELECT team FROM Scores) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: WITH with JOIN"),
        ("WITH Scores AS (SELECT team FROM Teams) SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: WITH with JOIN"),
        ("SELECT t.points FROM Teams t JOIN Scores s ON t.bogus = s.team",
         "42703", "column \"t.bogus\" does not exist"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON team = team",
         "42702", "column reference \"team\" is ambiguous"),
        ("SELECT t.team FROM Teams t LEFT JOIN Scores s ON t.team = team",
         "42702", "column reference \"team\" is ambiguous"),
        ("SELECT t.team FROM Teams t LEFT JOIN Scores s ON t.team = s.team WHERE t.nonexistent = 'a' LIMIT 0",
         "42703", "column \"t.nonexistent\" does not exist"),
        ("SELECT t.team FROM Teams t LEFT JOIN Scores s ON t.team = s.team WHERE nonexistent = 'a' LIMIT 0",
         "42703", "column \"nonexistent\" does not exist"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY s.nonexistent",
         "42703", "column \"s.nonexistent\" does not exist"),
        ("SELECT SUM(s.nonexistent) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42703", "column \"s.nonexistent\" does not exist"),
        ("SELECT SUM((points)) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42702", "column reference \"points\" is ambiguous"),
        ("SELECT SUM((z.points)) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42P01", "missing FROM-clause entry for table \"z\""),
        ("SELECT SUM((s.points + 1)) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: unsupported JOIN aggregate: SUM((s.points + 1))"),
        ("SELECT COUNT((1)) FROM Teams t JOIN Scores s ON t.team = s.team",
         "42601", "unsupported SQL: unsupported JOIN aggregate: COUNT((1))"),
        ("SELECT COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY nonexistent",
         "42703", "column \"nonexistent\" does not exist"),
        ("SELECT t.bucket AS division, COUNT(*) FROM Teams t JOIN Scores s ON t.team = s.team GROUP BY division",
         "42803", "column \"bucket\" must appear in the GROUP BY clause or be used in an aggregate function"),
        ("SELECT t.team FROM Teams t JOIN Scores s ON t.team = s.team WHERE points > 1",
         "42702", "column reference \"points\" is ambiguous"),
        ("SELECT t.team FROM Teams t LEFT JOIN Scores s ON t.team = s.team WHERE s.points IS NULL",
         "42601", "unsupported SQL: LEFT JOIN null tests require post-join filtering"),
    ];
    let mut responses = run(
        state,
        &[
            SCHEMA[0],
            SCHEMA[1],
            "CREATE TABLE Rankings (team TEXT, points TEXT)",
        ],
        queries.iter().chain(&bound).map(|&(sql, _, _)| sql),
        bound.map(|(sql, _, _)| sql),
    );
    for (sql, code, message) in queries.into_iter().chain(bound).chain(bound) {
        assert_error(responses.next().unwrap(), sql, code, message);
    }
}

fn single_table_escape(state: &mut State) {
    let queries = [
        "SELECT team FROM Teams WHERE team LIKE 'a!_%' ESCAPE '!'",
        "SELECT team FROM Teams WHERE team NOT LIKE 'a!_%' ESCAPE '!'",
        "SELECT COUNT(*) FROM Teams WHERE team LIKE 'a!_%' ESCAPE '!'",
        "SELECT team, COUNT(*) FROM Teams WHERE team ILIKE 'a!_%' ESCAPE '!' GROUP BY team",
        "UPDATE Teams SET team = 'changed' WHERE team ILIKE 'a!_%' ESCAPE '!'",
        "DELETE FROM Teams WHERE team NOT ILIKE 'a!_%' ESCAPE '!'",
    ];
    let mut results = run(
        state,
        &[SCHEMA[0], "INSERT INTO Teams (team) VALUES ('a_x'), ('b')"],
        queries
            .into_iter()
            .chain(["SELECT team FROM Teams ORDER BY team"]),
        [],
    );
    for query in queries {
        assert_error(
            results.next().unwrap(),
            query,
            "42601",
            "unsupported SQL: ESCAPE on LIKE or ILIKE",
        );
    }
    assert_eq!(results.next().unwrap().unwrap().column(), ["a_x", "b"]);
}

fn scenario(action: GroupedJoin) {
    testo::action::execute::<State, GroupedJoin, GroupedJoin>(
        State::default(),
        &[ActionInstance::Sync(action)],
    );
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn aggregates_use_joined_values() {
    scenario(GroupedJoin::Aggregates);
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn groups_and_distinct_use_typed_values() {
    scenario(GroupedJoin::TypedKeys);
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_accept_null_pages_public_names_and_folded_aliases() {
    scenario(GroupedJoin::NamesAndPages);
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_bind_input_columns_before_aliases() {
    scenario(GroupedJoin::Binding);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.like_escape")]
fn single_table_filters_reject_escape() {
    scenario(GroupedJoin::SingleTableEscape);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.like_escape")]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn joins_report_sqlstates_and_messages() {
    scenario(GroupedJoin::Refusals);
}
