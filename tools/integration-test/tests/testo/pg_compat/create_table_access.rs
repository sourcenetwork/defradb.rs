use std::net::SocketAddr;

use integration_test::scenario::identity as seeds;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::json;
use testo::prelude::*;

use super::foreign_key_access::{login, token};
use super::{assert_error, run_session, sql, Response, Session, WireError};

/// The identity that owns the node's access control, one it grants nothing,
/// and one it grants `create-collection`.
const OWNER: u64 = 1;
const OUTSIDER: u64 = 2;
const GRANTED: u64 = 3;

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: patch-collection";

const SELF_REFERENCE: &str =
    "ALTER TABLE Drafts ADD FOREIGN KEY (parent) REFERENCES Drafts(title) ON DELETE CASCADE";

/// What each session found when it made a table on a node with access
/// control on.
struct Report {
    /// The session that never logged in made a table.
    anonymous_creates: Response,
    /// The session that was granted nothing made a table.
    outsider_creates: Response,
    /// What the owner then found of that table.
    outsider_table: Response,
    /// The session that was granted `create-collection` made a table, and
    /// then a reference from it to itself.
    granted_creates: Response,
    granted_references: Response,
    /// That session wrote a row to its table and read it back.
    granted_rows: Vec<String>,
    /// The session that was granted nothing changed that table.
    outsider_references: Response,
    /// The node's owner made a table, and read it.
    owner_creates: Response,
    owner_rows: Response,
    /// The node's owner made that table again.
    owner_repeats: Response,
    /// The session that was granted nothing made a table inside `BEGIN`, and
    /// what the block then said of its next statement.
    outsider_in_block: Response,
    outsider_block_next: Response,
    /// The session that was granted `create-collection` made a table inside
    /// `BEGIN`, committed, and read it.
    granted_in_block: Response,
    granted_block_commit: Response,
    granted_block_rows: Response,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct CreateTableAccess;

impl Action for CreateTableAccess {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let report = state
            .block_on(edge.spawn(run_session(edge.clone(), Granting(edge.clone()))))
            .unwrap();
        // A session without the permission is refused as it is on every other
        // surface, and the table is not made. One that never logged in holds
        // nothing either.
        assert_error(
            report.anonymous_creates,
            "CREATE TABLE Anon",
            "42501",
            NOT_AUTHORIZED,
        );
        assert_error(
            report.outsider_creates,
            "CREATE TABLE Notes",
            "42501",
            NOT_AUTHORIZED,
        );
        // Notes is not a table: a read of it says so, rather than failing
        // some other way.
        assert_failure(
            report.outsider_table,
            "XX000",
            "Cannot query field \"Notes\" on type \"Query\"",
        );
        // A session with it makes a table, owns it, and so may change it,
        // which a session without it may not.
        assert!(
            report.granted_creates.is_ok(),
            "{:?}",
            report.granted_creates
        );
        assert!(
            report.granted_references.is_ok(),
            "{:?}",
            report.granted_references
        );
        assert_eq!(report.granted_rows, ["one"]);
        assert_error(
            report.outsider_references,
            SELF_REFERENCE,
            "42501",
            NOT_AUTHORIZED,
        );
        // The node's owner makes tables as it always could.
        assert!(report.owner_creates.is_ok(), "{:?}", report.owner_creates);
        assert!(report.owner_rows.is_ok(), "{:?}", report.owner_rows);
        // A table that cannot be made for another reason is not a refusal.
        assert_failure(report.owner_repeats, "42000", "");
        // Inside `BEGIN` the table is made as the session too: the one that
        // may not is refused and its block fails, the one that may makes it.
        assert_error(
            report.outsider_in_block,
            "CREATE TABLE Pending",
            "42501",
            NOT_AUTHORIZED,
        );
        assert_failure(report.outsider_block_next, "25P02", "");
        assert!(
            report.granted_in_block.is_ok(),
            "{:?}",
            report.granted_in_block
        );
        assert!(
            report.granted_block_commit.is_ok(),
            "{:?}",
            report.granted_block_commit
        );
        assert!(
            report.granted_block_rows.is_ok(),
            "{:?}",
            report.granted_block_rows
        );
    }
}

/// `response` is a server error with the SQLSTATE `code` whose text has
/// `message` in it.
fn assert_failure(response: Response, code: &str, message: &str) {
    let Err(WireError::Server(body)) = response else {
        panic!("expected {code} {message}, got {response:?}")
    };
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains(&format!("C{code}")), "{text}");
    assert!(text.contains(message), "{text}");
}

/// The session of the scenario, which grants `create-collection` over HTTP.
struct Granting(edge::Edge);

impl Session for Granting {
    type Output = Report;

    fn node_owner(&self) -> Option<String> {
        Some(seeds::did(OWNER))
    }

    async fn exchange(
        self,
        mut client: TcpStream,
        http: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let address = client.peer_addr()?;
        let anonymous_creates = sql(&mut client, "CREATE TABLE Anon (body TEXT)").await;
        let mut owner = login(address, OWNER).await?;
        let mut outsider = login(address, OUTSIDER).await?;

        grant_create_collection(&self.0, http, GRANTED).await;
        let mut granted = login(address, GRANTED).await?;

        let outsider_creates = sql(&mut outsider, "CREATE TABLE Notes (body TEXT)").await;
        let outsider_table = sql(&mut owner, "SELECT body FROM Notes").await;

        let granted_creates = sql(
            &mut granted,
            "CREATE TABLE Drafts (title TEXT, parent TEXT)",
        )
        .await;
        let granted_references = sql(&mut granted, SELF_REFERENCE).await;
        sql(
            &mut granted,
            "INSERT INTO Drafts (title, parent) VALUES ('one', 'none')",
        )
        .await?;
        let granted_rows = sql(&mut granted, "SELECT title FROM Drafts")
            .await?
            .column();
        let outsider_references = sql(&mut outsider, SELF_REFERENCE).await;

        let owner_creates = sql(&mut owner, "CREATE TABLE Owned (body TEXT)").await;
        let owner_rows = sql(&mut owner, "SELECT body FROM Owned").await;
        let owner_repeats = sql(&mut owner, "CREATE TABLE Owned (body TEXT)").await;

        sql(&mut outsider, "BEGIN").await?;
        let outsider_in_block = sql(&mut outsider, "CREATE TABLE Pending (body TEXT)").await;
        let outsider_block_next = sql(&mut outsider, "SELECT 1").await;
        sql(&mut outsider, "ROLLBACK").await?;
        sql(&mut granted, "BEGIN").await?;
        let granted_in_block = sql(&mut granted, "CREATE TABLE Staged (title TEXT)").await;
        let granted_block_commit = sql(&mut granted, "COMMIT").await;
        let granted_block_rows = sql(&mut granted, "SELECT title FROM Staged").await;
        Ok(Report {
            anonymous_creates,
            outsider_creates,
            outsider_table,
            granted_creates,
            granted_references,
            granted_rows,
            outsider_references,
            owner_creates,
            owner_rows,
            owner_repeats,
            outsider_in_block,
            outsider_block_next,
            granted_in_block,
            granted_block_commit,
            granted_block_rows,
        })
    }
}

/// The node's owner grants client identity `seed` `create-collection`.
async fn grant_create_collection(edge: &edge::Edge, http: SocketAddr, seed: u64) {
    let response = net::http::Client::new(edge.clone())
        .post(format!("http://{http}/api/v0/acp/node/relationship"))
        .header("Content-Type", "application/json")
        .header(
            "Authorization",
            format!("Bearer {}", token(OWNER, &http.to_string())),
        )
        .body(
            json!({ "Relation": "create-collection", "TargetActor": seeds::did(seed) }).to_string(),
        )
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.create_table_access")]
fn a_table_is_made_as_the_session_that_asked_for_it() {
    testo::action::execute::<State, CreateTableAccess, CreateTableAccess>(
        State::default(),
        &[ActionInstance::Sync(CreateTableAccess)],
    );
}

/// What a session found on a node whose access control is off.
struct Open {
    anonymous_creates: Response,
    anonymous_rows: Response,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct CreateTableWithoutAccessControl;

impl Action for CreateTableWithoutAccessControl {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let open = state
            .block_on(edge.spawn(run_session(edge.clone(), Unguarded)))
            .unwrap();
        assert!(
            open.anonymous_creates.is_ok(),
            "{:?}",
            open.anonymous_creates
        );
        assert!(open.anonymous_rows.is_ok(), "{:?}", open.anonymous_rows);
    }
}

/// The session of the scenario: a node with no owner, so no access control.
struct Unguarded;

impl Session for Unguarded {
    type Output = Open;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: SocketAddr,
    ) -> Result<Self::Output, WireError> {
        let anonymous_creates = sql(&mut client, "CREATE TABLE Notes (body TEXT)").await;
        let anonymous_rows = sql(&mut client, "SELECT body FROM Notes").await;
        Ok(Open {
            anonymous_creates,
            anonymous_rows,
        })
    }
}

/// With node access control off, every session makes a table, as before.
#[test]
#[mantra_macros::req_test("defra.pg_compat.create_table_access")]
fn a_table_is_made_by_any_session_while_access_control_is_off() {
    testo::action::execute::<State, CreateTableWithoutAccessControl, CreateTableWithoutAccessControl>(
        State::default(),
        &[ActionInstance::Sync(CreateTableWithoutAccessControl)],
    );
}
