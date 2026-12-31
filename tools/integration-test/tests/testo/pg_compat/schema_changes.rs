//! Index, drop and alter statements change the table they name, in the
//! transaction of the session that sent them.

use std::net::SocketAddr;
use std::path::PathBuf;

use integration_test::scenario::identity as seeds;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::{json, Value};
use testo::prelude::*;

use super::foreign_key_access::{login, token, OUTSIDER, OWNER};
use super::script::{columns, drive, execute, fails, indexes, ok, refused, refused_with, rows};
use super::{run_session, sql, Session, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum Scenario {
    IndexUsed,
    UniqueOverDuplicates,
    DropIndex,
    DropTable,
    Alter,
    Refusals,
    Rollback,
}

impl Action for Scenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::IndexUsed => drive(state, index_used),
            Self::UniqueOverDuplicates => drive(state, unique_over_duplicates),
            Self::DropIndex => drive(state, drop_index),
            Self::DropTable => drive(state, drop_table),
            Self::Alter => drive(state, alter),
            Self::Refusals => drive(state, refusals),
            Self::Rollback => drive(state, rollback),
        }
    }
}

const UNIQUE: &str = "violates unique index";
const DUPLICATED: &str = "is duplicated";

/// Every `indexFetches` an `@explain(type: execute)` of `query` reports, summed.
async fn index_fetches(http: SocketAddr, query: &str) -> u64 {
    let edge = edge::testing::edge();
    let response = net::http::Client::new(edge)
        .post(format!("http://{http}/api/v0/graphql"))
        .json(&json!({ "query": format!("query @explain(type: execute) {{ {query} }}") }))
        .send()
        .await
        .unwrap();
    let body = response.json::<Value>().await.unwrap();
    fn sum(value: &Value) -> u64 {
        match value {
            Value::Object(map) => map
                .iter()
                .map(|(key, value)| match (key.as_str(), value.as_u64()) {
                    ("indexFetches", Some(count)) => count,
                    _ => sum(value),
                })
                .sum(),
            Value::Array(items) => items.iter().map(sum).sum(),
            _ => 0,
        }
    }
    assert!(body.get("errors").is_none(), "{body}");
    sum(&body)
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_created_index_is_used_by_queries() {
    execute(Scenario::IndexUsed);
}

async fn index_used(mut client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Ev (id INTEGER PRIMARY KEY, kind TEXT, n INTEGER)",
    )
    .await;
    for id in 1..=20 {
        ok(
            client,
            &format!(
                "INSERT INTO Ev (id, kind, n) VALUES ({id}, 'k{}', {id})",
                id % 4
            ),
        )
        .await;
    }
    let find = r#"Ev(filter: {kind: {_eq: "k1"}}) { id }"#;
    assert_eq!(
        index_fetches(http, find).await,
        0,
        "nothing indexes kind yet"
    );

    ok(client, "CREATE INDEX ev_kind_idx ON Ev (kind)").await;
    ok(client, "CREATE INDEX ON Ev (n DESC, kind)").await;
    assert_eq!(
        indexes(client, "Ev").await,
        ["Ev_n_kind_idx", "Ev_pkey", "ev_kind_idx"]
    );
    assert!(
        index_fetches(http, find).await > 0,
        "the query did not fetch through the index"
    );
    assert_eq!(
        rows(client, "SELECT id FROM Ev WHERE kind = 'k1'")
            .await
            .len(),
        5
    );

    // An index that exists is not made again.
    ok(
        client,
        "CREATE INDEX IF NOT EXISTS ev_kind_idx ON Ev (kind)",
    )
    .await;
    refused(
        client,
        "CREATE INDEX ev_kind_idx ON Ev (n)",
        "42P07",
        "relation \"ev_kind_idx\" already exists",
    )
    .await;
    refused(
        client,
        "CREATE INDEX Ev ON Ev (n)",
        "42P07",
        "relation \"Ev\" already exists",
    )
    .await;
    refused(
        client,
        "CREATE INDEX ON Missing (n)",
        "42P01",
        "relation \"Missing\" does not exist",
    )
    .await;
    refused(
        client,
        "CREATE INDEX ON Ev (nope)",
        "42703",
        "column \"nope\" does not exist",
    )
    .await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_unique_index_over_duplicates_is_refused() {
    execute(Scenario::UniqueOverDuplicates);
}

async fn unique_over_duplicates(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Dup (id INTEGER PRIMARY KEY, v TEXT)").await;
    ok(
        client,
        "INSERT INTO Dup (id, v) VALUES (1, 'x'), (2, 'x'), (3, 'y'), (4, NULL), (5, NULL)",
    )
    .await;
    refused(
        client,
        "CREATE UNIQUE INDEX dup_v ON Dup (v)",
        "23505",
        DUPLICATED,
    )
    .await;
    assert_eq!(indexes(client, "Dup").await, ["Dup_pkey"]);
    // The refused index is no rule: the rows may still repeat.
    ok(client, "INSERT INTO Dup (id, v) VALUES (6, 'y')").await;

    ok(client, "DELETE FROM Dup WHERE id IN (2, 6)").await;
    ok(client, "CREATE UNIQUE INDEX dup_v ON Dup (v)").await;
    assert_eq!(indexes(client, "Dup").await, ["Dup_pkey", "dup_v"]);
    refused(
        client,
        "INSERT INTO Dup (id, v) VALUES (7, 'x')",
        "23505",
        UNIQUE,
    )
    .await;
    ok(client, "INSERT INTO Dup (id, v) VALUES (8, NULL)").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn drop_index_removes_the_rule_and_the_name() {
    execute(Scenario::DropIndex);
}

async fn drop_index(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Acct (id INTEGER PRIMARY KEY, email TEXT UNIQUE)",
    )
    .await;
    ok(client, "CREATE UNIQUE INDEX acct_extra ON Acct (email, id)").await;
    ok(client, "INSERT INTO Acct (id, email) VALUES (1, 'a')").await;
    refused(
        client,
        "INSERT INTO Acct (id, email) VALUES (1, 'b')",
        "23505",
        UNIQUE,
    )
    .await;

    ok(client, "DROP INDEX acct_extra").await;
    assert_eq!(
        indexes(client, "Acct").await,
        ["Acct_email_key", "Acct_pkey"]
    );
    // A key is an index, and dropping it ends its rule.
    ok(client, "DROP INDEX Acct_pkey").await;
    ok(client, "INSERT INTO Acct (id, email) VALUES (1, 'b')").await;
    refused(
        client,
        "INSERT INTO Acct (id, email) VALUES (2, 'a')",
        "23505",
        UNIQUE,
    )
    .await;
    ok(client, "DROP INDEX IF EXISTS Acct_email_key, nothing_here").await;
    ok(client, "INSERT INTO Acct (id, email) VALUES (2, 'a')").await;
    assert!(indexes(client, "Acct").await.is_empty());
    // The names are free again.
    ok(client, "CREATE INDEX acct_extra ON Acct (id)").await;

    refused(
        client,
        "DROP INDEX nothing_here",
        "42704",
        "index \"nothing_here\" does not exist",
    )
    .await;
    ok(client, "DROP INDEX IF EXISTS nothing_here").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_dropped_table_with_rows_can_be_created_again_empty() {
    execute(Scenario::DropTable);
}

async fn drop_table(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Gone (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
    )
    .await;
    ok(
        client,
        "INSERT INTO Gone (id, v) VALUES (1, 'a'), (2, 'b'), (3, 'c')",
    )
    .await;
    ok(client, "DROP TABLE Gone").await;
    assert!(fails(client, "SELECT id FROM Gone").await);
    assert!(indexes(client, "Gone").await.is_empty());

    ok(
        client,
        "CREATE TABLE Gone (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
    )
    .await;
    assert!(rows(client, "SELECT id, v FROM Gone").await.is_empty());
    ok(client, "INSERT INTO Gone (id, v) VALUES (1, 'a')").await;
    assert_eq!(rows(client, "SELECT id, v FROM Gone").await, ["1,a"]);

    // Rows that were deleted leave no more than rows that were not.
    ok(client, "DELETE FROM Gone WHERE id = 1").await;
    ok(client, "INSERT INTO Gone (id, v) VALUES (2, 'b')").await;
    ok(client, "DROP TABLE Gone").await;
    ok(client, "CREATE TABLE Gone (id INTEGER)").await;
    assert!(rows(client, "SELECT id FROM Gone").await.is_empty());

    // A table with a column added is dropped whole.
    ok(client, "INSERT INTO Gone (id) VALUES (1)").await;
    ok(client, "ALTER TABLE Gone ADD COLUMN extra TEXT").await;
    ok(client, "DROP TABLE Gone").await;
    assert!(fails(client, "SELECT id FROM Gone").await);

    refused(
        client,
        "DROP TABLE Gone",
        "42P01",
        "table \"Gone\" does not exist",
    )
    .await;
    ok(client, "DROP TABLE IF EXISTS Gone").await;
    ok(client, "CREATE TABLE A1 (id INTEGER)").await;
    ok(client, "CREATE TABLE A2 (id INTEGER)").await;
    ok(client, "DROP TABLE IF EXISTS A1, Nothing, A2").await;
    assert!(fails(client, "SELECT id FROM A1").await);
    assert!(fails(client, "SELECT id FROM A2").await);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn alter_table_adds_columns_and_unique_keys() {
    execute(Scenario::Alter);
}

async fn alter(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Item (id INTEGER PRIMARY KEY, name TEXT NOT NULL, tag TEXT DEFAULT 'none')",
    )
    .await;
    ok(
        client,
        "INSERT INTO Item (id, name) VALUES (1, 'a'), (2, 'b')",
    )
    .await;

    ok(client, "ALTER TABLE Item ADD COLUMN note TEXT").await;
    assert_eq!(
        rows(client, "SELECT id, note FROM Item").await,
        ["1,~", "2,~"],
        "a stored row reads NULL in the column added after it"
    );
    ok(
        client,
        "INSERT INTO Item (id, name, note) VALUES (3, 'c', 'n')",
    )
    .await;
    // The rules of the table are those of the table as it is now.
    refused(
        client,
        "INSERT INTO Item (id, name) VALUES (1, 'z')",
        "23505",
        UNIQUE,
    )
    .await;
    refused(
        client,
        "INSERT INTO Item (id, note) VALUES (9, 'z')",
        "23502",
        "Name: name",
    )
    .await;
    ok(client, "INSERT INTO Item (id, name) VALUES (4, 'd')").await;
    assert_eq!(
        rows(client, "SELECT id, tag FROM Item WHERE id = 4").await,
        ["4,none"]
    );

    ok(
        client,
        "ALTER TABLE Item ADD COLUMN IF NOT EXISTS note TEXT",
    )
    .await;
    refused(
        client,
        "ALTER TABLE Item ADD COLUMN note TEXT",
        "42701",
        "column \"note\" of relation \"Item\" already exists",
    )
    .await;
    refused(
        client,
        "ALTER TABLE Missing ADD COLUMN x TEXT",
        "42P01",
        "relation \"Missing\" does not exist",
    )
    .await;
    ok(client, "ALTER TABLE IF EXISTS Missing ADD COLUMN x TEXT").await;

    ok(client, "ALTER TABLE Item ADD COLUMN code TEXT UNIQUE").await;
    ok(
        client,
        "ALTER TABLE Item ADD CONSTRAINT item_name UNIQUE (name)",
    )
    .await;
    assert_eq!(
        indexes(client, "Item").await,
        ["Item_code_key", "Item_pkey", "item_name"]
    );
    ok(client, "UPDATE Item SET code = 'c1' WHERE id = 1").await;
    refused(
        client,
        "UPDATE Item SET code = 'c1' WHERE id = 2",
        "23505",
        UNIQUE,
    )
    .await;
    refused(
        client,
        "INSERT INTO Item (id, name) VALUES (7, 'a')",
        "23505",
        UNIQUE,
    )
    .await;

    // A key the rows already break is refused, and not made.
    ok(
        client,
        "INSERT INTO Item (id, name, note) VALUES (5, 'e', 'n')",
    )
    .await;
    refused(
        client,
        "ALTER TABLE Item ADD CONSTRAINT item_note UNIQUE (note)",
        "23505",
        DUPLICATED,
    )
    .await;
    assert!(!indexes(client, "Item")
        .await
        .contains(&"item_note".to_owned()));
    // The operations before the one refused are undone with it.
    refused(
        client,
        "ALTER TABLE Item ADD COLUMN extra TEXT, ADD CONSTRAINT item_note UNIQUE (note)",
        "23505",
        DUPLICATED,
    )
    .await;
    assert!(fails(client, "SELECT extra FROM Item").await);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_change_that_cannot_be_applied_is_refused_and_changes_nothing() {
    execute(Scenario::Refusals);
}

async fn refusals(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE T (id INTEGER PRIMARY KEY, v TEXT)").await;
    ok(client, "INSERT INTO T (id, v) VALUES (1, 'a')").await;
    for (statement, fragment) in [
        ("CREATE INDEX ON T (lower(v))", "an expression index"),
        ("CREATE INDEX ON T (v) WHERE v > 'a'", "a partial index"),
        (
            "CREATE INDEX ON T USING hash (v)",
            "an index method other than btree",
        ),
        ("CREATE INDEX ON T (v) INCLUDE (id)", "INCLUDE columns"),
        (
            "CREATE INDEX ON T (v NULLS FIRST)",
            "NULLS FIRST and NULLS LAST in an index",
        ),
        ("DROP VIEW T", "DROP VIEW"),
        ("ALTER TABLE T DROP COLUMN v", "ALTER TABLE"),
        ("ALTER TABLE T RENAME TO U", "ALTER TABLE"),
        (
            "ALTER TABLE T ADD COLUMN x TEXT, DROP COLUMN v",
            "ALTER TABLE",
        ),
        (
            "ALTER TABLE T ADD COLUMN n INTEGER NOT NULL",
            "adding a NOT NULL column",
        ),
        (
            "ALTER TABLE T ADD COLUMN d TEXT DEFAULT 'a'",
            "adding a column with a DEFAULT",
        ),
        ("ALTER TABLE T ADD COLUMN c TEXT CHECK (c > 'a')", "CHECK"),
        ("ALTER TABLE T ADD PRIMARY KEY (v)", "ALTER TABLE"),
    ] {
        let response = sql(client, statement).await;
        refused_with(response, statement, "0A000", fragment);
    }
    // Nothing the refused statements asked for was done.
    assert!(fails(client, "SELECT x FROM T").await);
    assert!(fails(client, "SELECT n FROM T").await);
    assert!(fails(client, "SELECT d FROM T").await);
    assert!(fails(client, "SELECT c FROM T").await);
    assert_eq!(indexes(client, "T").await, ["T_pkey"]);
    assert_eq!(rows(client, "SELECT id, v FROM T").await, ["1,a"]);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_schema_change_is_undone_by_rollback() {
    execute(Scenario::Rollback);
}

async fn rollback(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Base (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
    )
    .await;
    ok(client, "INSERT INTO Base (id, v) VALUES (1, 'a')").await;

    ok(client, "BEGIN").await;
    ok(client, "CREATE TABLE Fresh (id INTEGER PRIMARY KEY)").await;
    ok(client, "CREATE UNIQUE INDEX base_id_v ON Base (id, v)").await;
    ok(client, "ALTER TABLE Base ADD COLUMN extra TEXT").await;
    ok(client, "DROP INDEX Base_v_key").await;
    ok(client, "ROLLBACK").await;
    assert!(
        fails(client, "SELECT id FROM Fresh").await,
        "Fresh was kept"
    );
    assert!(
        fails(client, "SELECT extra FROM Base").await,
        "extra was kept"
    );
    assert_eq!(indexes(client, "Base").await, ["Base_pkey", "Base_v_key"]);
    refused(
        client,
        "INSERT INTO Base (id, v) VALUES (2, 'a')",
        "23505",
        UNIQUE,
    )
    .await;

    ok(client, "BEGIN").await;
    ok(client, "DROP TABLE Base").await;
    ok(client, "ROLLBACK").await;
    assert_eq!(rows(client, "SELECT id, v FROM Base").await, ["1,a"]);
    refused(
        client,
        "INSERT INTO Base (id, v) VALUES (1, 'b')",
        "23505",
        UNIQUE,
    )
    .await;

    // COMMIT keeps what the transaction made.
    ok(client, "BEGIN").await;
    ok(client, "CREATE TABLE Kept (id INTEGER PRIMARY KEY)").await;
    ok(client, "ALTER TABLE Base ADD COLUMN extra TEXT").await;
    ok(client, "COMMIT").await;
    assert!(rows(client, "SELECT id FROM Kept").await.is_empty());
    assert_eq!(rows(client, "SELECT id, extra FROM Base").await, ["1,~"]);

    // A refusal inside an explicit transaction puts the connection in the Error
    // state, and COMMIT then discards what the transaction made.
    ok(client, "BEGIN").await;
    ok(client, "CREATE TABLE Lost (id INTEGER PRIMARY KEY)").await;
    refused(
        client,
        "ALTER TABLE Base ADD COLUMN extra TEXT",
        "42701",
        "already exists",
    )
    .await;
    ok(client, "COMMIT").await;
    assert!(fails(client, "SELECT id FROM Lost").await, "Lost was kept");
    Ok(())
}

/// A caller the owner granted `create-collection` and nothing else.
#[derive(Clone, Debug, Serialize)]
struct Granted;

struct GrantedSession(edge::Edge);

impl Action for Granted {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), GrantedSession(edge.clone()))))
            .unwrap();
    }
}

impl Session for GrantedSession {
    type Output = ();

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(self, client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
        let address = client.peer_addr()?;
        let mut owner = login(address, OWNER).await?;
        let mut outsider = login(address, OUTSIDER).await?;
        let (owner, outsider) = (&mut owner, &mut outsider);

        // `POST /api/v0/collections` asks for `create-collection` or
        // `patch-collection` and nothing else, so `CREATE TABLE` asks for no more.
        refused(
            outsider,
            "CREATE TABLE Mine (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
            "42501",
            "Permission: patch-collection",
        )
        .await;
        // The refusal comes before the node's tables are read, so a name that
        // is taken is not told to a caller who may not make tables.
        ok(owner, "CREATE TABLE Taken (id INTEGER PRIMARY KEY)").await;
        refused(
            outsider,
            "CREATE TABLE Taken (id INTEGER PRIMARY KEY)",
            "42501",
            "Permission: patch-collection",
        )
        .await;
        grant(&self.0, http, "create-collection").await;
        ok(
            outsider,
            "CREATE TABLE Mine (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
        )
        .await;
        assert_eq!(indexes(owner, "Mine").await, ["Mine_pkey", "Mine_v_key"]);
        Ok(())
    }
}

/// Let the outsider do what the node permission `relation` names.
async fn grant(edge: &edge::Edge, http: SocketAddr, relation: &str) {
    let response = net::http::Client::new(edge.clone())
        .post(format!("http://{http}/api/v0/acp/node/relationship"))
        .header(
            "Authorization",
            format!("Bearer {}", token(OWNER, &http.to_string())),
        )
        .json(&json!({ "Relation": relation, "TargetActor": seeds::did(OUTSIDER) }))
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
}

/// What a caller who holds a permission or not is told.
#[derive(Clone, Copy, Debug, Serialize)]
enum Rights {
    /// The permission is checked before anything is said of what exists.
    NothingIsSaid,
    /// `DROP TABLE` asks for what the HTTP operations it stands for ask.
    DropTable,
}

struct RightsSession(edge::Edge, Rights);

impl Action for Rights {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(
                edge.clone(),
                RightsSession(edge.clone(), *self),
            )))
            .unwrap();
    }
}

impl Session for RightsSession {
    type Output = ();

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(self, client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
        let address = client.peer_addr()?;
        let mut owner = login(address, OWNER).await?;
        let mut outsider = login(address, OUTSIDER).await?;
        let (owner, outsider) = (&mut owner, &mut outsider);
        match self.1 {
            Rights::NothingIsSaid => {
                ok(
                    owner,
                    "CREATE TABLE Secret (id INTEGER PRIMARY KEY, r INTEGER)",
                )
                .await;
                // A table that is there, one that is not, a name that is taken
                // and one that is free are refused alike.
                for statement in [
                    "CREATE INDEX IF NOT EXISTS Secret ON Missing (r)",
                    "CREATE INDEX IF NOT EXISTS Secret_pkey ON Secret (r)",
                    "CREATE INDEX IF NOT EXISTS Free_idx ON Secret (r)",
                    "ALTER TABLE Missing ADD FOREIGN KEY (r) REFERENCES Secret (id)",
                    "ALTER TABLE IF EXISTS Missing ADD FOREIGN KEY (r) REFERENCES Secret (id)",
                    "ALTER TABLE Secret ADD FOREIGN KEY (r) REFERENCES Secret (id)",
                    "ALTER TABLE IF EXISTS Secret ADD FOREIGN KEY (r) REFERENCES Secret (id)",
                    "DROP TABLE IF EXISTS Missing",
                    "DROP TABLE Missing",
                    "DROP TABLE Secret",
                    "DROP INDEX IF EXISTS Free_idx",
                    "DROP INDEX Secret_pkey",
                ] {
                    let response = sql(outsider, statement).await;
                    refused_with(response, statement, "42501", "not authorized");
                }
            }
            Rights::DropTable => {
                ok(owner, "CREATE TABLE Empty (id INTEGER PRIMARY KEY)").await;
                ok(owner, "CREATE TABLE Full (id INTEGER PRIMARY KEY)").await;
                ok(owner, "INSERT INTO Full (id) VALUES (1)").await;
                refused(outsider, "DROP TABLE Empty", "42501", "patch-collection").await;
                grant(&self.0, http, "patch-collection").await;
                // The rows are read to be purged, even when there are none.
                refused(outsider, "DROP TABLE Empty", "42501", "get-collection").await;
                grant(&self.0, http, "get-collection").await;
                ok(outsider, "DROP TABLE Empty").await;
                // Purging the rows of a table that holds some needs more.
                refused(outsider, "DROP TABLE Full", "42501", "truncate-collection").await;
                assert_eq!(rows(owner, "SELECT id FROM Full").await, ["1"]);
                grant(&self.0, http, "truncate-collection").await;
                ok(outsider, "DROP TABLE Full").await;
                assert!(fails(owner, "SELECT id FROM Full").await);
            }
        }
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_caller_without_a_permission_is_told_nothing_of_what_exists() {
    testo::action::execute::<State, Rights, Rights>(
        State::default(),
        &[ActionInstance::Sync(Rights::NothingIsSaid)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn drop_table_needs_patch_get_and_truncate_when_it_holds_rows() {
    testo::action::execute::<State, Rights, Rights>(
        State::default(),
        &[ActionInstance::Sync(Rights::DropTable)],
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_caller_holding_only_what_http_needs_creates_a_table() {
    testo::action::execute::<State, Granted, Granted>(
        State::default(),
        &[ActionInstance::Sync(Granted)],
    );
}

/// A node that has an owner: its owner may change tables and an outsider may not.
#[derive(Clone, Copy, Debug, Serialize)]
struct Permissions;

impl Action for Permissions {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
    }
}

impl Session for Permissions {
    type Output = ();

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(self, client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
        let address = client.peer_addr()?;
        let mut owner = login(address, OWNER).await?;
        let mut outsider = login(address, OUTSIDER).await?;
        let (owner, outsider) = (&mut owner, &mut outsider);

        ok(
            owner,
            "CREATE TABLE Owned (id INTEGER PRIMARY KEY, v TEXT UNIQUE)",
        )
        .await;
        ok(owner, "INSERT INTO Owned (id, v) VALUES (1, 'a')").await;
        let before = indexes(owner, "Owned").await;

        for statement in [
            "CREATE TABLE Mine (id INTEGER PRIMARY KEY)",
            "CREATE INDEX owned_v ON Owned (v)",
            "ALTER TABLE Owned ADD COLUMN extra TEXT",
            "ALTER TABLE Owned ADD CONSTRAINT owned_id UNIQUE (id, v)",
            "DROP INDEX Owned_v_key",
            "DROP TABLE Owned",
        ] {
            let response = sql(outsider, statement).await;
            refused_with(response, statement, "42501", "not authorized");
        }
        assert!(fails(owner, "SELECT id FROM Mine").await);
        assert!(fails(owner, "SELECT extra FROM Owned").await);
        assert_eq!(indexes(owner, "Owned").await, before);
        assert_eq!(rows(owner, "SELECT id, v FROM Owned").await, ["1,a"]);
        refused(
            owner,
            "INSERT INTO Owned (id, v) VALUES (2, 'a')",
            "23505",
            UNIQUE,
        )
        .await;

        // The owner's own changes are applied, as the owner.
        ok(owner, "ALTER TABLE Owned ADD COLUMN extra TEXT").await;
        ok(owner, "DROP TABLE Owned").await;
        assert!(fails(owner, "SELECT id FROM Owned").await);
        Ok(())
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_session_without_permission_changes_nothing() {
    testo::action::execute::<State, Permissions, Permissions>(
        State::default(),
        &[ActionInstance::Sync(Permissions)],
    );
}

/// A node on disk, stopped and started again on its data.
#[derive(Clone, Debug, Serialize)]
struct Restart;

#[derive(Clone, Copy)]
enum Phase {
    Define,
    Check,
}

struct OnDisk(PathBuf, Phase);

impl Session for OnDisk {
    type Output = ();

    fn rootdir(&self) -> Option<PathBuf> {
        Some(self.0.clone())
    }

    async fn exchange(self, mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
        let client = &mut client;
        match self.1 {
            Phase::Define => {
                ok(
                    client,
                    "CREATE TABLE Kept (a TEXT, b INTEGER, name TEXT NOT NULL, \
                     tier TEXT DEFAULT 'free', PRIMARY KEY (a, b), UNIQUE (name))",
                )
                .await;
                ok(client, "CREATE INDEX kept_tier_idx ON Kept (tier)").await;
                ok(client, "CREATE TABLE Dropped (id INTEGER)").await;
                ok(client, "DROP TABLE Dropped").await;
                ok(
                    client,
                    "INSERT INTO Kept (a, b, name) VALUES ('x', 1, 'n1')",
                )
                .await;
            }
            Phase::Check => {
                assert_eq!(
                    indexes(client, "Kept").await,
                    ["Kept_name_key", "Kept_pkey", "kept_tier_idx"]
                );
                refused(
                    client,
                    "INSERT INTO Kept (a, b, name) VALUES ('x', 1, 'n2')",
                    "23505",
                    UNIQUE,
                )
                .await;
                refused(
                    client,
                    "INSERT INTO Kept (a, b, name) VALUES ('y', 1, 'n1')",
                    "23505",
                    UNIQUE,
                )
                .await;
                refused(
                    client,
                    "INSERT INTO Kept (a, b) VALUES ('y', 2)",
                    "23502",
                    "Name: name",
                )
                .await;
                ok(
                    client,
                    "INSERT INTO Kept (a, b, name) VALUES ('y', 2, 'n2')",
                )
                .await;
                assert_eq!(
                    rows(client, "SELECT a, b, tier FROM Kept").await,
                    ["x,1,free", "y,2,free"]
                );
                assert_eq!(
                    columns(client, "Kept").await,
                    ["a,NO", "b,NO", "name,NO", "tier,YES"]
                );
                assert!(fails(client, "SELECT id FROM Dropped").await);
            }
        }
        Ok(())
    }
}

impl Action for Restart {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let root = tempfile::tempdir().unwrap();
        let edge = edge::testing::edge();
        for phase in [Phase::Define, Phase::Check] {
            state
                .block_on(edge.spawn(run_session(
                    edge.clone(),
                    OnDisk(root.path().to_path_buf(), phase),
                )))
                .unwrap();
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn tables_keys_and_indexes_survive_a_restart() {
    testo::action::execute::<State, Restart, Restart>(
        State::default(),
        &[ActionInstance::Sync(Restart)],
    );
}
