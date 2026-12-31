use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{connect, run_session, sql, Session, WireError};

const ALTER: &str =
    "ALTER TABLE Posts ADD FOREIGN KEY (author) REFERENCES Users(name) ON DELETE CASCADE";
const LIKES: &str = "CREATE TABLE Likes (post TEXT REFERENCES Posts(title) ON DELETE CASCADE)";
const DELETE_ADA: &str = "DELETE FROM Users WHERE name = 'Ada'";
const POSTS: &str = "SELECT title FROM Posts";
const KEYS: &str = "SELECT a.attname FROM pg_catalog.pg_index i \
    JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
    WHERE i.indrelid = 'Keyed'::regclass AND i.indisprimary";
const REFERENCES: &str = "SELECT tc.table_name FROM information_schema.table_constraints tc \
    JOIN information_schema.constraint_column_usage ccu \
    ON (tc.constraint_name = ccu.constraint_name) WHERE (tc.constraint_type = 'FOREIGN KEY')";
const INDEXES: &str = "SELECT indexname FROM pg_catalog.pg_indexes";
const KEYED: &str = "CREATE TABLE Keyed (code TEXT PRIMARY KEY)";
const INDEX: &str = "CREATE INDEX keyed_code ON Keyed (code)";

/// What each scenario starts from: one user and the post it wrote, with no
/// reference between the tables yet.
const SETUP: [&str; 4] = [
    "CREATE TABLE Users (name TEXT, city TEXT)",
    "CREATE TABLE Posts (title TEXT, author TEXT)",
    "INSERT INTO Users (name, city) VALUES ('Ada', 'York')",
    "INSERT INTO Posts (title, author) VALUES ('hello', 'Ada')",
];

/// One step of a scenario, on the session that owns the transaction or on a
/// second session of the same node.
#[derive(Clone, Copy, Debug, Serialize)]
enum Step {
    Run(&'static str),
    RunOther(&'static str),
    Refused(&'static str),
    Rows(&'static str),
    RowsOther(&'static str),
    /// A statement that fails with the SQLSTATE `code`.
    Fails(&'static str, &'static str),
    /// A reference that no transaction may stage as one of many: it fails
    /// with the SQLSTATE `code` and says `message`.
    Oversized(&'static str, &'static str),
    /// The session that owns the transaction is dropped, and a new one takes
    /// its place.
    Reconnect,
}

/// The steps, and the rows each `Rows` step must have seen, in order.
#[derive(Clone, Copy, Debug, Serialize)]
struct Scenario {
    steps: &'static [Step],
    seen: &'static [&'static [&'static str]],
}

impl Action for Scenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let session = Script {
            scenario: *self,
            edge: edge.clone(),
        };
        let seen = state
            .block_on(edge.spawn(run_session(edge.clone(), session)))
            .unwrap();
        assert_eq!(seen, self.seen);
    }
}

struct Script {
    scenario: Scenario,
    edge: edge::Edge,
}

impl Session for Script {
    type Output = Vec<Vec<String>>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let mut other = connect(&self.edge, client.peer_addr()?).await?;
        for statement in SETUP {
            sql(&mut client, statement).await?;
        }
        let mut seen = Vec::new();
        for step in self.scenario.steps {
            match *step {
                Step::Run(statement) => {
                    sql(&mut client, statement).await?;
                }
                Step::RunOther(statement) => {
                    sql(&mut other, statement).await?;
                }
                Step::Refused(statement) => {
                    let response = sql(&mut client, statement).await;
                    assert!(
                        matches!(response, Err(WireError::Server(_))),
                        "{statement} was not refused: {response:?}"
                    );
                }
                Step::Fails(code, statement) => {
                    assert_failure(sql(&mut client, statement).await, code, "");
                }
                Step::Oversized(code, message) => {
                    let statement = format!(
                        "ALTER TABLE Posts ADD FOREIGN KEY ({}) REFERENCES Users(name) \
                         ON DELETE CASCADE",
                        "a".repeat(1 << 20)
                    );
                    assert_failure(sql(&mut client, &statement).await, code, message);
                }
                Step::Reconnect => {
                    let address = client.peer_addr()?;
                    drop(std::mem::replace(
                        &mut client,
                        connect(&self.edge, address).await?,
                    ));
                }
                Step::Rows(query) => seen.push(sorted(sql(&mut client, query).await?)),
                Step::RowsOther(query) => seen.push(sorted(sql(&mut other, query).await?)),
            }
        }
        Ok(seen)
    }
}

/// `response` is a server error with the SQLSTATE `code` whose text has
/// `message` in it.
fn assert_failure(response: super::Response, code: &str, message: &str) {
    let Err(WireError::Server(body)) = response else {
        panic!("expected {code} {message}, got {response:?}")
    };
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains(&format!("C{code}")), "{text}");
    assert!(text.contains(message), "{text}");
}

fn sorted(output: super::QueryOutput) -> Vec<String> {
    let mut rows = output.column();
    rows.sort_unstable();
    rows
}

fn check(steps: &'static [Step], seen: &'static [&'static [&'static str]]) {
    testo::action::execute::<State, Scenario, Scenario>(
        State::default(),
        &[ActionInstance::Sync(Scenario { steps, seen })],
    );
}

/// A reference registered in a block that rolled back is not followed by a
/// delete, and the next block that commits does not publish it either.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_rolled_back_reference_is_never_followed() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Run("ROLLBACK"),
            Run("BEGIN"),
            Run("COMMIT"),
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
    // ABORT ends a block like ROLLBACK.
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Run("ABORT"),
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
    // The table is part of the block, so it is gone with what it registered:
    // a table made again under its name has no reference to follow.
    check(
        &[
            Run("BEGIN"),
            Run(LIKES),
            Run("ROLLBACK"),
            Fails("42P01", "INSERT INTO Likes (post) VALUES ('hello')"),
            Run("CREATE TABLE Likes (post TEXT)"),
            Run("INSERT INTO Likes (post) VALUES ('hello')"),
            Run("DELETE FROM Posts WHERE title = 'hello'"),
            Rows("SELECT post FROM Likes"),
        ],
        &[&["hello"]],
    );
}

/// The references of a block that commits are followed, by every session.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_committed_reference_cascades() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Run("COMMIT"),
            RunOther(DELETE_ADA),
            RowsOther(POSTS),
        ],
        &[&[]],
    );
    check(
        &[
            Run("BEGIN"),
            Run(LIKES),
            Run("COMMIT"),
            Run("INSERT INTO Likes (post) VALUES ('hello')"),
            Run("DELETE FROM Posts WHERE title = 'hello'"),
            Rows("SELECT post FROM Likes"),
        ],
        &[&[]],
    );
}

/// Outside a block a statement registers at once.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_statement_outside_a_block_registers_at_once() {
    use Step::*;
    check(
        &[Run(ALTER), RunOther(DELETE_ADA), RowsOther(POSTS)],
        &[&[]],
    );
}

/// Inside its block a reference is followed, by the block's own delete; no
/// other session follows it before the commit, and one does after.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_reference_is_private_to_its_transaction_until_it_commits() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            // The other session deletes the user the reference joins: it is
            // not registered for it, so the post stays.
            RunOther(DELETE_ADA),
            RowsOther(POSTS),
            Run("COMMIT"),
            Run("INSERT INTO Users (name) VALUES ('Bea')"),
            Run("INSERT INTO Posts (title, author) VALUES ('bye', 'Bea')"),
            RunOther("DELETE FROM Users WHERE name = 'Bea'"),
            RowsOther(POSTS),
        ],
        &[&["hello"], &["hello"]],
    );
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Run(DELETE_ADA),
            Rows(POSTS),
            Run("ROLLBACK"),
            Rows(POSTS),
        ],
        &[&[], &["hello"]],
    );
}

/// A block that failed commits nothing: its `COMMIT` rolls back, and so does
/// what it registered.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_failed_block_commits_nothing() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Refused("SELECT missing FROM Posts"),
            Run("COMMIT"),
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
}

/// A commit the database refuses leaves nothing registered: a second session
/// wrote the same part of the row first.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_refused_commit_registers_nothing() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Run("UPDATE Users SET city = 'Bath' WHERE name = 'Ada'"),
            RunOther("UPDATE Users SET city = 'Hull' WHERE name = 'Ada'"),
            Refused("COMMIT"),
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
}

/// A primary key and an index follow their block like a reference: the
/// block's own catalog reads list them, no other session does until the
/// commit, and a block that ends without one leaves neither.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn keys_and_indexes_follow_their_transaction() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(KEYED),
            Run(INDEX),
            Rows(KEYS),
            Rows(INDEXES),
            RowsOther(KEYS),
            RowsOther(INDEXES),
            Run("COMMIT"),
            RowsOther(KEYS),
            RowsOther(INDEXES),
        ],
        &[
            &["code"],
            &["Keyed_pkey", "keyed_code"],
            &[],
            &[],
            &["code"],
            &["Keyed_pkey", "keyed_code"],
        ],
    );
    check(
        &[
            Run("BEGIN"),
            Run(KEYED),
            Run(INDEX),
            Run("ROLLBACK"),
            Rows(KEYS),
            Rows(INDEXES),
        ],
        &[&[], &[]],
    );
}

/// A block that stages more DDL than its bound is refused at the statement
/// that goes over, which fails the block as any refused statement does: what
/// it staged before is dropped with the rest at its `ROLLBACK`.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_transaction_stages_a_bounded_amount() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Oversized(
                "54000",
                "a transaction may stage at most 1048576 bytes of DDL",
            ),
            Fails("25P02", "SELECT 1"),
            Run("ROLLBACK"),
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
}

/// A session that ends with its block open registers nothing: a delete of
/// another session does not follow what it declared.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn a_session_that_ends_registers_nothing() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Reconnect,
            Run(DELETE_ADA),
            Rows(POSTS),
        ],
        &[&["hello"]],
    );
}

/// The catalog of a block lists the references it registered, no other
/// session does until the commit, and a block that rolls back leaves none.
#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
fn references_follow_their_transaction_in_the_catalog() {
    use Step::*;
    check(
        &[
            Run("BEGIN"),
            Run(ALTER),
            Rows(REFERENCES),
            RowsOther(REFERENCES),
            Run("COMMIT"),
            RowsOther(REFERENCES),
        ],
        &[&["Posts"], &[], &["Posts"]],
    );
    check(
        &[Run("BEGIN"), Run(ALTER), Run("ROLLBACK"), Rows(REFERENCES)],
        &[&[]],
    );
}
