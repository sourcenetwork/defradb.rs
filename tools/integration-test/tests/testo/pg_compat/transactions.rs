//! A transaction reads the tables it changed, and a change that conflicts
//! with another is refused where it commits.

use std::net::SocketAddr;

use integration_test::scenario::identity as seeds;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::foreign_key_access::{login, OWNER};
use super::script::{columns, drive, execute, fails, indexes, ok, refused, rows};
use super::{read_rows, run_session, send_describe, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum Scenario {
    Reads,
    Dropped,
    ForeignKeyAlter,
}

impl Action for Scenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::Reads => drive(state, reads),
            Self::Dropped => drive(state, dropped),
            Self::ForeignKeyAlter => drive(state, foreign_key_alter),
        }
    }
}

/// The names of the columns `query` describes, as a client preparing it asks.
async fn described(client: &mut TcpStream, query: &str) -> Result<Vec<String>, WireError> {
    send_describe(client, query).await?;
    let output = read_rows(client).await?;
    Ok(output.fields.into_iter().map(|(name, _)| name).collect())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_transaction_reads_the_tables_it_changed() {
    execute(Scenario::Reads);
}

async fn reads(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "BEGIN").await;
    ok(
        client,
        "CREATE TABLE Fresh (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
    )
    .await;
    assert_eq!(
        rows(
            client,
            "INSERT INTO Fresh (id, v) VALUES (1, 'a') RETURNING id, v"
        )
        .await,
        ["1,a"]
    );
    ok(client, "INSERT INTO Fresh (id, v) VALUES (2, 'b')").await;
    assert_eq!(
        rows(client, "SELECT id, v FROM Fresh").await,
        ["1,a", "2,b"]
    );
    assert_eq!(
        rows(client, "SELECT id FROM Fresh WHERE v = 'b'").await,
        ["2"]
    );
    assert_eq!(
        rows(client, "SELECT DISTINCT v FROM Fresh").await,
        ["a", "b"]
    );
    assert_eq!(
        rows(client, "SELECT id FROM Fresh UNION SELECT id FROM Fresh").await,
        ["1", "2"]
    );
    assert_eq!(
        rows(
            client,
            "INSERT INTO Fresh (id, v) VALUES (1, 'z') \
             ON CONFLICT (id) DO UPDATE SET v = 'c' RETURNING id, v"
        )
        .await,
        ["1,c"]
    );
    assert_eq!(
        indexes(client, "Fresh").await,
        ["Fresh_pkey", "Fresh_v_key"]
    );
    assert_eq!(
        rows(
            client,
            "SELECT table_name FROM information_schema.tables WHERE table_name = 'Fresh'"
        )
        .await,
        ["Fresh"]
    );
    assert_eq!(columns(client, "Fresh").await, ["id,NO", "v,YES"]);
    assert_eq!(
        described(client, "SELECT id, v FROM Fresh").await?,
        ["id", "v"]
    );

    ok(client, "ALTER TABLE Fresh ADD COLUMN extra TEXT").await;
    assert_eq!(
        rows(client, "SELECT id, extra FROM Fresh").await,
        ["1,~", "2,~"]
    );
    assert_eq!(
        described(client, "SELECT id, extra FROM Fresh").await?,
        ["id", "extra"]
    );
    assert_eq!(
        columns(client, "Fresh").await,
        ["extra,YES", "id,NO", "v,YES"]
    );
    ok(client, "CREATE INDEX fresh_extra ON Fresh (extra)").await;
    assert_eq!(
        indexes(client, "Fresh").await,
        ["Fresh_pkey", "Fresh_v_key", "fresh_extra"]
    );
    ok(client, "ROLLBACK").await;

    assert!(fails(client, "SELECT id FROM Fresh").await);
    assert!(rows(
        client,
        "SELECT table_name FROM information_schema.tables WHERE table_name = 'Fresh'"
    )
    .await
    .is_empty());
    assert!(indexes(client, "Fresh").await.is_empty());
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_table_dropped_in_a_transaction_is_gone_there_and_can_be_made_again() {
    execute(Scenario::Dropped);
}

async fn dropped(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Gone (id INTEGER PRIMARY KEY)").await;
    ok(client, "INSERT INTO Gone (id) VALUES (1)").await;

    ok(client, "BEGIN").await;
    ok(client, "DROP TABLE Gone").await;
    refused(
        client,
        "SELECT id FROM Gone",
        "42P01",
        "relation \"Gone\" does not exist",
    )
    .await;
    ok(client, "ROLLBACK").await;
    assert_eq!(rows(client, "SELECT id FROM Gone").await, ["1"]);

    // Every kind of read says so, whichever arm of a set operation it is in.
    ok(client, "CREATE TABLE Live (id INTEGER PRIMARY KEY)").await;
    for read in [
        "SELECT id FROM Gone UNION SELECT id FROM Gone",
        "SELECT id FROM Gone INTERSECT SELECT id FROM Live",
        "SELECT id FROM Live EXCEPT SELECT id FROM Gone",
        "SELECT DISTINCT id FROM Gone",
        "SELECT COUNT(*) FROM Gone",
        "SELECT COUNT(DISTINCT id) FROM Gone",
        "SELECT id, COUNT(*) FROM Gone GROUP BY id",
    ] {
        ok(client, "BEGIN").await;
        ok(client, "DROP TABLE Gone").await;
        refused(client, read, "42P01", "relation \"Gone\" does not exist").await;
        ok(client, "ROLLBACK").await;
    }

    ok(client, "BEGIN").await;
    ok(client, "DROP TABLE Gone").await;
    assert!(rows(
        client,
        "SELECT table_name FROM information_schema.tables WHERE table_name = 'Gone'"
    )
    .await
    .is_empty());
    ok(client, "CREATE TABLE Gone (id INTEGER PRIMARY KEY, w TEXT)").await;
    ok(client, "INSERT INTO Gone (id, w) VALUES (2, 'x')").await;
    assert_eq!(rows(client, "SELECT id, w FROM Gone").await, ["2,x"]);
    ok(client, "COMMIT").await;
    assert_eq!(rows(client, "SELECT id, w FROM Gone").await, ["2,x"]);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_reference_alter_runs_in_the_transaction_and_honours_if_exists() {
    execute(Scenario::ForeignKeyAlter);
}

async fn foreign_key_alter(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Parent (id INTEGER PRIMARY KEY)").await;
    ok(
        client,
        "ALTER TABLE IF EXISTS Missing ADD FOREIGN KEY (a) REFERENCES Parent(id)",
    )
    .await;
    refused(
        client,
        "ALTER TABLE Missing ADD FOREIGN KEY (a) REFERENCES Parent(id)",
        "42P01",
        "relation \"Missing\" does not exist",
    )
    .await;

    ok(client, "BEGIN").await;
    ok(
        client,
        "CREATE TABLE Child (id INTEGER PRIMARY KEY, a INTEGER)",
    )
    .await;
    ok(
        client,
        "ALTER TABLE Child ADD FOREIGN KEY (a) REFERENCES Parent(id)",
    )
    .await;
    ok(client, "COMMIT").await;
    assert!(rows(client, "SELECT id FROM Child").await.is_empty());
    Ok(())
}

/// A node that has an owner, so a second connection can sign in as the same
/// identity: two sessions of one caller.
#[derive(Clone, Copy, Debug, Serialize)]
struct Race;

impl Action for Race {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Race {
    type Output = ();

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(self, client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
        let address = client.peer_addr()?;
        let mut first = login(address, OWNER).await?;
        let mut second = login(address, OWNER).await?;
        let (first, second) = (&mut first, &mut second);

        // What one session committed is there for the next statement of another.
        for number in 0..20 {
            ok(first, "BEGIN").await;
            ok(
                first,
                &format!("CREATE TABLE Seen{number} (id INTEGER PRIMARY KEY)"),
            )
            .await;
            ok(first, "COMMIT").await;
            assert!(
                !fails(second, &format!("SELECT id FROM Seen{number}")).await,
                "Seen{number} was not there after its COMMIT"
            );
        }

        // Two transactions that take one name: the one that commits second
        // is refused as a conflict, and asking again is told the name is taken.
        for (create, again) in [
            (
                "CREATE TABLE Taken (id INTEGER)",
                "CREATE TABLE Taken (id INTEGER)",
            ),
            (
                "CREATE TABLE IF NOT EXISTS Maybe (id INTEGER)",
                "CREATE TABLE Maybe (id INTEGER)",
            ),
            (
                "CREATE TABLE Base (id INTEGER)",
                "CREATE TABLE Base (id INTEGER)",
            ),
        ] {
            ok(first, "BEGIN").await;
            ok(second, "BEGIN").await;
            ok(first, create).await;
            ok(second, create).await;
            ok(first, "COMMIT").await;
            refused(second, "COMMIT", "40001", "").await;
            refused(second, again, "42P07", "already exists").await;
        }

        // The same for an index name, over two tables.
        ok(first, "CREATE TABLE One (a INTEGER)").await;
        ok(first, "CREATE TABLE Two (a INTEGER)").await;
        ok(first, "BEGIN").await;
        ok(second, "BEGIN").await;
        ok(first, "CREATE INDEX shared ON One (a)").await;
        ok(second, "CREATE INDEX shared ON Two (a)").await;
        ok(first, "COMMIT").await;
        refused(second, "COMMIT", "40001", "").await;
        assert_eq!(indexes(first, "One").await, ["shared"]);
        assert!(indexes(first, "Two").await.is_empty());

        // A read of the catalog decides nothing, so another session's change
        // of a table it does not name does not fail the transaction that read.
        ok(first, "CREATE TABLE Watched (id INTEGER PRIMARY KEY)").await;
        ok(first, "BEGIN").await;
        rows(first, "SELECT indexname FROM pg_catalog.pg_indexes").await;
        ok(second, "CREATE TABLE Elsewhere (id INTEGER PRIMARY KEY)").await;
        ok(first, "INSERT INTO Watched (id) VALUES (1)").await;
        ok(first, "COMMIT").await;
        assert_eq!(rows(first, "SELECT id FROM Watched").await, ["1"]);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn two_transactions_that_take_one_name_do_not_both_commit() {
    testo::action::execute::<State, Race, Race>(State::default(), &[ActionInstance::Sync(Race)]);
}
