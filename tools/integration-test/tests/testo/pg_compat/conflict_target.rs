use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use self::BatchExpected::{Complete, Error, ReturnedIds, Rows, StoredIds};
use super::{run_session, sql, sql_with_tag, Session, WireError};

mod paging;

#[derive(Clone, Copy, Debug, Serialize)]
struct ValuesBatch;

#[derive(Debug)]
enum BatchExpected {
    Complete(&'static [u8], &'static [&'static str]),
    Rows(&'static [&'static str]),
    ReturnedIds,
    StoredIds,
    Error(&'static str, Option<&'static str>),
}

// The integer hint rejects the update assignment before either row runs.
// wire::failed_upsert_batch_never_commits_its_prefix covers a staged first row.
const INVALID_ASSIGNMENT: &str = "INSERT INTO Stock (item, quantity) VALUES \
    ('new', 2), ('existing', 3) ON CONFLICT (item) DO UPDATE SET quantity = 'invalid'";

const BAD_SIGN: BatchExpected = Error(
    "42601",
    Some("unsupported SQL: unary sign requires a numeric literal"),
);

const REPEATED_QUANTITY: BatchExpected = Error(
    "42701",
    Some(r#"column "quantity" specified more than once"#),
);

const BATCH: &[(&str, BatchExpected)] = &[
    (
        "INSERT INTO Stores (city, label) VALUES ('York', 'partial'), ('Bath') \
         ON CONFLICT (city) DO NOTHING",
        Error(
            "42601",
            Some("unsupported SQL: VALUES row has 1 values but 2 columns specified"),
        ),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'old'), ('York', 'new') \
         ON CONFLICT DO NOTHING",
        Rows(&[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'ignored'), ('Bath', 'third') \
         ON CONFLICT (city) DO UPDATE SET label = 'changed'",
        Complete(b"INSERT 0 2\0", &[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('York', 'skip'), ('Hull', 'skip') \
         ON CONFLICT (city) DO NOTHING",
        Complete(b"INSERT 0 0\0", &[]),
    ),
    (
        "SELECT label FROM Stores ORDER BY label",
        Rows(&["changed", "new", "third"]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('York', 'skip'), ('Ely', 'fourth') \
         ON CONFLICT (city) DO NOTHING",
        Complete(b"INSERT 0 1\0", &[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'ignored') \
         ON CONFLICT (city) DO UPDATE SET label = 'revised'",
        Complete(b"INSERT 0 1\0", &[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Leeds', 'before'), ('Leeds', 'ignored') \
         ON CONFLICT (city) DO UPDATE SET label = 'after' RETURNING label",
        Complete(b"INSERT 0 2\0", &["before", "after"]),
    ),
    (
        "SELECT label FROM Stores WHERE city = 'Leeds'",
        Rows(&["after"]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'skip'), ('Derby', 'fresh') \
         ON CONFLICT (city) DO NOTHING RETURNING label",
        Complete(b"INSERT 0 1\0", &["fresh"]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'ignored') \
         ON CONFLICT (city) DO UPDATE SET label = 'invalid' WHERE city = 'Hull'",
        Error(
            "42601",
            Some("unsupported SQL: ON CONFLICT DO UPDATE WHERE is not supported"),
        ),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES ('Oxford', 'invalid') \
         ON CONFLICT ON CONSTRAINT stores_city_key DO NOTHING",
        Error(
            "42601",
            Some("unsupported SQL: ON CONFLICT DO NOTHING requires a column conflict target"),
        ),
    ),
    (
        "SELECT label FROM Stores ORDER BY label",
        Rows(&["after", "fourth", "fresh", "new", "revised", "third"]),
    ),
    (
        "INSERT INTO Branches (city, branch, label) VALUES \
         ('Bath', 'east', 'added'), (-22, 'east', 'ignored') \
         ON CONFLICT (city, branch) DO UPDATE SET label = 'changed' RETURNING _docID",
        ReturnedIds,
    ),
    (
        "SELECT _docID FROM Branches WHERE branch = 'east' ORDER BY label",
        StoredIds,
    ),
    (
        "SELECT label FROM Branches WHERE city = '-22'",
        Rows(&["changed"]),
    ),
    (
        "INSERT INTO Branches (city, branch, label) VALUES \
         ('Bath', 'east', 'skip'), ('-22', 'east', 'skip') \
         ON CONFLICT (city, branch) DO NOTHING RETURNING _docID",
        Complete(b"INSERT 0 0\0", &[]),
    ),
    (
        "INSERT INTO Branches (city, branch, label) VALUES \
         ('Ely', 'west', 'first'), (- +22, 'west', 'second') \
         ON CONFLICT DO NOTHING RETURNING _docID",
        ReturnedIds,
    ),
    (
        "SELECT _docID FROM Branches WHERE branch = 'west' ORDER BY label",
        StoredIds,
    ),
    (
        "SELECT city FROM Branches WHERE label = 'second'",
        Rows(&["-22"]),
    ),
    (
        "INSERT INTO Branches (city, branch, label) VALUES \
         ('York', NULL, 'another'), ('York', 'null', 'skip') \
         ON CONFLICT (city, branch) DO NOTHING RETURNING label",
        Complete(b"INSERT 0 1\0", &["another"]),
    ),
    (
        "INSERT INTO Branches (city, branch, label) VALUES \
         ('York', NULL, 'third'), ('York', 'null', 'ignored') \
         ON CONFLICT (city, branch) DO UPDATE SET label = 'updated' RETURNING label",
        Complete(b"INSERT 0 2\0", &["third", "updated"]),
    ),
    (
        "SELECT label FROM Branches WHERE city = 'York' ORDER BY label",
        Rows(&["another", "initial", "third", "updated"]),
    ),
    (
        INVALID_ASSIGNMENT,
        Error("42601", Some("unsupported SQL: invalid integer: invalid")),
    ),
    ("SELECT item FROM Stock", Rows(&["existing"])),
    ("BEGIN", Complete(b"BEGIN\0", &[])),
    (
        "INSERT INTO Stock (item, quantity) VALUES ('pending', 4)",
        Rows(&[]),
    ),
    (
        "SELECT item FROM Stock WHERE item = 'pending'",
        Rows(&["pending"]),
    ),
    (
        INVALID_ASSIGNMENT,
        Error("42601", Some("unsupported SQL: invalid integer: invalid")),
    ),
    ("SELECT item FROM Stock", Error("25P02", None)),
    ("COMMIT", Complete(b"ROLLBACK\0", &[])),
    ("SELECT item FROM Stock", Rows(&["existing"])),
    (
        "INSERT INTO Stores (city, label) VALUES ('22', 'original')",
        Complete(b"INSERT 0 1\0", &[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES (+22, 'ignored') ON CONFLICT (city) DO NOTHING",
        Complete(b"INSERT 0 0\0", &[]),
    ),
    (
        "INSERT INTO Stores (city, label) VALUES (+22, 'ignored') \
         ON CONFLICT (city) DO UPDATE SET label = 'matched'",
        Complete(b"INSERT 0 1\0", &[]),
    ),
    (
        "SELECT label FROM Stores WHERE city = '22'",
        Rows(&["matched"]),
    ),
    (
        "SELECT item FROM Stock WHERE quantity IN (+1, 3)",
        Rows(&["existing"]),
    ),
    (
        "SELECT item FROM Stock WHERE quantity BETWEEN +1 AND +2",
        Rows(&["existing"]),
    ),
    (
        "UPDATE Stock SET quantity = 2 WHERE quantity = +1",
        Complete(b"UPDATE 1\0", &[]),
    ),
    (
        "SELECT item FROM Stock WHERE quantity = +2",
        Rows(&["existing"]),
    ),
    (
        "SELECT item FROM Stock WHERE quantity BETWEEN -2 AND +CAST(2 AS INTEGER)",
        Rows(&["existing"]),
    ),
    ("SELECT item FROM Stock WHERE quantity = -2", Rows(&[])),
    ("SELECT item FROM Stock WHERE item = +'existing'", BAD_SIGN),
    (
        "SELECT item FROM Stock WHERE item = - -'existing'",
        BAD_SIGN,
    ),
    (
        "SELECT item FROM Stock WHERE quantity IN (2, +true)",
        BAD_SIGN,
    ),
    (
        "UPDATE Stock SET quantity = -NULL WHERE quantity = 2",
        BAD_SIGN,
    ),
    (
        "INSERT INTO Stock (item, quantity) VALUES ('partial', 3), (+NULL, 4) \
         ON CONFLICT (item) DO NOTHING",
        BAD_SIGN,
    ),
    ("SELECT item FROM Stock", Rows(&["existing"])),
    (
        "INSERT INTO Stock (quantity, quantity) VALUES (1, 2)",
        REPEATED_QUANTITY,
    ),
    (
        r#"INSERT INTO Stock (quantity, item, "quantity") VALUES (1, 'a', 2), (3, 'b', 4)"#,
        REPEATED_QUANTITY,
    ),
    (
        "INSERT INTO Stock (quantity, quantity) VALUES (1, 2) ON CONFLICT DO NOTHING",
        REPEATED_QUANTITY,
    ),
    (
        "INSERT INTO Stock (item, quantity, quantity) VALUES ('existing', 3, 4) \
         ON CONFLICT (item) DO UPDATE SET quantity = 5 RETURNING quantity",
        REPEATED_QUANTITY,
    ),
    ("SELECT quantity FROM Stock", Rows(&["2"])),
    (
        "INSERT INTO Stores (city, label) VALUES ('same', 'same') RETURNING label",
        Complete(b"INSERT 0 1\0", &["same"]),
    ),
];

impl Action for ValuesBatch {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let responses = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let mut returned_ids = None;
        for ((query, expected), response) in BATCH.iter().zip(responses) {
            match (expected, response) {
                (Complete(tag, rows), Ok((values, command))) => {
                    assert_eq!(command.as_slice(), *tag, "{query}");
                    assert_eq!(values.as_slice(), *rows, "{query}");
                }
                (Rows(rows), Ok((values, _))) => {
                    assert_eq!(values.as_slice(), *rows, "{query}");
                }
                (ReturnedIds, Ok((ids, command))) => {
                    assert_eq!(command, b"INSERT 0 2\0", "{query}");
                    let [first, second] = ids.as_slice() else {
                        panic!("{query}: expected two document IDs, got {ids:?}");
                    };
                    assert!(!first.is_empty() && !second.is_empty(), "{query}");
                    assert_ne!(first, second, "{query}");
                    returned_ids = Some(ids);
                }
                (StoredIds, Ok((ids, _))) => {
                    assert_eq!(ids, returned_ids.take().unwrap(), "{query}");
                }
                (Error(code, message), Err(WireError::Server(body))) => {
                    let field = |tag| {
                        body.split(|&byte| byte == 0)
                            .find_map(|part| part.strip_prefix(&[tag]))
                    };
                    assert_eq!(field(b'C'), Some(code.as_bytes()), "{query}");
                    if let Some(message) = message {
                        assert_eq!(field(b'M'), Some(message.as_bytes()), "{query}");
                    }
                }
                (expected, response) => panic!("{query}: expected {expected:?}, got {response:?}"),
            }
        }
    }
}

impl Session for ValuesBatch {
    type Output = Vec<Result<(Vec<String>, Vec<u8>), WireError>>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Stores (city TEXT, label TEXT)").await?;
        sql(
            &mut client,
            "CREATE TABLE Branches (city TEXT, branch TEXT, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Branches (city, branch, label) VALUES \
             ('-22', 'east', 'original'), ('York', NULL, 'initial'), ('York', 'null', 'control')",
        )
        .await?;
        sql(
            &mut client,
            "CREATE TABLE Stock (item TEXT, quantity INTEGER)",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Stock (item, quantity) VALUES ('existing', 1)",
        )
        .await?;
        let mut responses = Vec::with_capacity(BATCH.len());
        for (query, _) in BATCH {
            match sql_with_tag(&mut client, query).await {
                Err(error @ WireError::Io(_)) => return Err(error),
                response => responses.push(response.map(|(output, tag)| (output.column(), tag))),
            }
        }
        Ok(responses)
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
#[mantra_macros::req_test("defra.pg_compat.signed_literals")]
#[mantra_macros::req_test("defra.pg_compat.insert_targets")]
fn upsert_values_batch_is_atomic() {
    testo::action::execute::<State, ValuesBatch, ValuesBatch>(
        State::default(),
        &[ActionInstance::Sync(ValuesBatch)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ConflictTarget;

impl Action for ConflictTarget {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (refusal, mut values, mut updated) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let Err(WireError::Server(body)) = refusal else {
            panic!("expected a PostgreSQL error for the missing target column");
        };
        let mut fields = body.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"C42601"));
        assert!(fields.any(|field| field
            == b"Munsupported SQL: ON CONFLICT column `branch` is not in the INSERT column list"));
        values.sort_unstable();
        assert_eq!(values, ["first", "second"]);
        updated.sort_unstable();
        assert_eq!(updated, ["changed", "coerced", "first"]);
    }
}

impl Session for ConflictTarget {
    type Output = (super::Response, Vec<String>, Vec<String>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(
            &mut client,
            "CREATE TABLE Stores (city TEXT, branch TEXT, label TEXT)",
        )
        .await?;
        sql(&mut client, "INSERT INTO Stores (city, branch, label) VALUES ('Leeds', 'east', 'first'), ('Leeds', 'west', 'second')").await?;
        let refusal = sql(&mut client, "INSERT INTO Stores (city, label) VALUES ('Leeds', 'third') ON CONFLICT (city, branch) DO UPDATE SET label = 'changed'").await;
        let values = sql(&mut client, "SELECT label FROM Stores").await?;
        sql(&mut client, "INSERT INTO Stores (city, branch, label) VALUES ('Leeds', 'west', 'third') ON CONFLICT (city, branch) DO UPDATE SET label = 'changed'").await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, branch, label) VALUES ('22', 'east', 'original')",
        )
        .await?;
        sql(
            &mut client,
            "INSERT INTO Stores (city, branch, label) VALUES (22, 'east', 'duplicate') \
             ON CONFLICT (city, branch) DO UPDATE SET label = 'coerced'",
        )
        .await?;
        let updated = sql(&mut client, "SELECT label FROM Stores").await?;
        Ok((refusal, values.column(), updated.column()))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn a_partial_conflict_target_leaves_existing_rows_unchanged() {
    testo::action::execute::<State, ConflictTarget, ConflictTarget>(
        State::default(),
        &[ActionInstance::Sync(ConflictTarget)],
    );
}
