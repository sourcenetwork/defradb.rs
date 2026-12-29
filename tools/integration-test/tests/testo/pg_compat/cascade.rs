use std::net::TcpListener;

use cli::commands::client::http_client::HttpClient;
use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use serde_json::json;
use testo::prelude::*;

use super::{
    read_message, run_session, run_session_on, send_query, sql, sql_with_tag, Session, WireError,
};

#[derive(Clone, Copy, Debug, Serialize)]
struct Parents;

impl Action for Parents {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (removed, stores, staff, shifts) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(removed, [["York", "North"], ["York", "South"]]);
        assert_eq!(stores, ["14"]);
        assert_eq!(staff, ["Dana"]);
        assert_eq!(shifts, ["Dana"]);
    }
}

impl Session for Parents {
    type Output = (Vec<[String; 2]>, Vec<String>, Vec<String>, Vec<String>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        for query in [
            "CREATE TABLE Stores (code INTEGER, city TEXT, shop TEXT)",
            "CREATE TABLE Staff (name TEXT, branch INTEGER REFERENCES Stores(code) ON DELETE CASCADE)",
            "CREATE TABLE Shifts (worker TEXT REFERENCES Staff(name) ON DELETE CASCADE)",
            "INSERT INTO Stores (code, city, shop) VALUES \
             (12, 'York', 'North'), (13, 'York', 'South'), (14, 'Bath', 'West')",
            "INSERT INTO Staff (name, branch) VALUES \
             ('Ada', 12), ('O''B\"rien\\north', 13), ('Cal', 13), ('Dana', 14)",
            "INSERT INTO Shifts (worker) VALUES ('Ada'), ('O''B\"rien\\north'), ('Cal'), ('Dana')",
        ] {
            sql(&mut client, query).await?;
        }
        send_query(
            &mut client,
            "DELETE FROM Stores WHERE city = 'York' RETURNING city, shop",
        )
        .await?;
        let mut removed = Vec::new();
        let mut body = Vec::new();
        loop {
            match read_message(&mut client, &mut body).await? {
                b'Z' => break,
                b'E' => return Err(WireError::Server(body)),
                b'D' => {
                    // The numeric code used for discovery must not leak into RETURNING.
                    assert_eq!(&body[..2], &2u16.to_be_bytes());
                    let mut fields = &body[2..];
                    let row = std::array::from_fn(|_| {
                        let len = u32::from_be_bytes(fields[..4].try_into().unwrap()) as usize;
                        let value = std::str::from_utf8(&fields[4..4 + len]).unwrap().to_owned();
                        fields = &fields[4 + len..];
                        value
                    });
                    removed.push(row);
                }
                _ => {}
            }
        }
        removed.sort_unstable();
        let stores = sql(&mut client, "SELECT code FROM Stores").await?;
        let staff = sql(&mut client, "SELECT name FROM Staff").await?;
        let shifts = sql(&mut client, "SELECT worker FROM Shifts").await?;
        Ok((removed, stores.column(), staff.column(), shifts.column()))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.parents")]
fn deleting_two_parents_removes_both_families() {
    testo::action::execute::<State, Parents, Parents>(
        State::default(),
        &[ActionInstance::Sync(Parents)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct JsonObject;

struct JsonFamily(HttpClient);

impl Action for JsonObject {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let http = HttpClient::new(&url, &edge).unwrap();
        let (deletion, stores, staff) = state
            .block_on(edge.spawn(run_session_on(edge.clone(), JsonFamily(http), listener)))
            .unwrap();
        let Err(WireError::Server(error)) = deletion else {
            panic!("expected a JSON object cascade key to be refused");
        };
        let mut fields = error.split(|byte| *byte == 0);
        assert!(fields.clone().any(|field| field == b"C0A000"));
        assert!(fields
            .any(|field| { field == b"MON DELETE CASCADE requires a scalar key in Stores.code" }));
        assert_eq!(stores, [r#"{"branch":12}"#]);
        assert_eq!(staff, [r#"{"branch":12}"#]);
    }
}

impl Session for JsonFamily {
    type Output = (super::Response, Vec<String>, Vec<String>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Stores (code JSON)").await?;
        sql(
            &mut client,
            "CREATE TABLE Staff (store JSON REFERENCES Stores(code) ON DELETE CASCADE)",
        )
        .await?;
        // SQL string literals would store JSON strings, not objects.
        for (table, column) in [("Stores", "code"), ("Staff", "store")] {
            self.0
                .add_docs(
                    None,
                    table,
                    &[json!({(column): {"branch": 12}})],
                    &Default::default(),
                )
                .await
                .map_err(std::io::Error::other)?;
        }
        let deletion = sql(&mut client, "DELETE FROM Stores").await;
        let stores = sql(&mut client, "SELECT code FROM Stores").await?;
        let staff = sql(&mut client, "SELECT store FROM Staff").await?;
        Ok((deletion, stores.column(), staff.column()))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.parents")]
fn a_json_object_key_refuses_the_delete() {
    testo::action::execute::<State, JsonObject, JsonObject>(
        State::default(),
        &[ActionInstance::Sync(JsonObject)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Composite;

impl Action for Composite {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let (create, alter, survivors) = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        for response in [create, alter] {
            let Err(WireError::Server(error)) = response else {
                panic!("expected a composite cascade to be refused");
            };
            let mut fields = error.split(|byte| *byte == 0);
            assert!(fields.clone().any(|field| field == b"C42601"));
            assert!(fields.any(|field| {
                field == b"Munsupported SQL: ON DELETE CASCADE requires a single-column foreign key"
            }));
        }
        assert_eq!(survivors, ["other"]);
    }
}

impl Session for Composite {
    type Output = (super::Response, super::Response, Vec<String>);

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(&mut client, "CREATE TABLE Parent (code TEXT, city TEXT)").await?;
        let create = sql(
            &mut client,
            "CREATE TABLE Child (branch TEXT, city TEXT, FOREIGN KEY (branch, city) \
             REFERENCES Parent(code, city) ON DELETE CASCADE)",
        )
        .await;
        sql(&mut client, "CREATE TABLE Child (branch TEXT, city TEXT)").await?;
        let alter = sql(
            &mut client,
            "ALTER TABLE Child ADD FOREIGN KEY (branch, city) \
             REFERENCES Parent(code, city) ON DELETE CASCADE",
        )
        .await;
        for query in [
            "INSERT INTO Parent (code, city) VALUES ('same', 'gone')",
            "INSERT INTO Child (branch, city) VALUES ('same', 'other')",
            "DELETE FROM Parent",
        ] {
            sql(&mut client, query).await?;
        }
        Ok((
            create,
            alter,
            sql(&mut client, "SELECT city FROM Child").await?.column(),
        ))
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.parents")]
fn composite_cascades_do_not_install_partial_references() {
    testo::action::execute::<State, Composite, Composite>(
        State::default(),
        &[ActionInstance::Sync(Composite)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Cycle;

struct CycleResult {
    deleted: Vec<String>,
    staff: Vec<String>,
    repeat_tag: Vec<u8>,
    remaining: Vec<String>,
    self_tag: Vec<u8>,
    after_self: Vec<String>,
    cycle_tag: Vec<u8>,
    left: Vec<String>,
    right: Vec<String>,
    trunk_tag: Vec<u8>,
    trunks: Vec<String>,
    branches: Vec<String>,
    leaves: Vec<String>,
    missing_tag: Vec<u8>,
    orphans: Vec<String>,
    staged_tag: Vec<u8>,
    staged_nodes: Vec<String>,
    restored_nodes: Vec<String>,
}

impl Action for Cycle {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let result = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert_eq!(result.deleted, ["Ada"]);
        assert_eq!(result.staff, ["Dana"]);
        assert_eq!(result.repeat_tag, b"DELETE 1\0");
        assert_eq!(result.remaining, ["Dana"]);
        assert_eq!(result.self_tag, b"DELETE 1\0");
        assert!(result.after_self.is_empty());
        assert_eq!(result.cycle_tag, b"DELETE 1\0");
        assert_eq!(result.left, ["keep"]);
        assert_eq!(result.right, ["keep"]);
        assert_eq!(result.trunk_tag, b"DELETE 1\0");
        assert_eq!(result.trunks, ["keep", "other"]);
        assert_eq!(result.branches, ["other"]);
        assert_eq!(result.leaves, ["null", "other", "unlinked"]);
        assert_eq!(result.missing_tag, b"DELETE 0\0");
        assert_eq!(result.orphans, ["orphan"]);
        assert_eq!(result.staged_tag, b"DELETE 1\0");
        assert!(result.staged_nodes.is_empty());
        assert_eq!(result.restored_nodes, ["orphan"]);
    }
}

impl Session for Cycle {
    type Output = CycleResult;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        sql(
            &mut client,
            "CREATE TABLE Staff (name TEXT, manager TEXT REFERENCES Staff(name) ON DELETE CASCADE)",
        )
        .await?;
        // Ben is reachable only through a second manager key (Cal).
        sql(
            &mut client,
            "INSERT INTO Staff (name, manager) VALUES \
             ('Ada', 'Ben'), ('Ben', 'Cal'), ('Cal', 'Ada'), ('Dana', 'Dana')",
        )
        .await?;
        let deleted = sql(
            &mut client,
            "DELETE FROM Staff WHERE name = 'Ada' RETURNING name",
        )
        .await?;
        let staff = sql(&mut client, "SELECT name FROM Staff").await?;
        // Reuse both the original predicate and manager = 'Ada' in a new
        // statement. A retained visit set would leave Eli behind.
        sql(
            &mut client,
            "INSERT INTO Staff (name, manager) VALUES ('Ada', 'Dana'), ('Eli', 'Ada')",
        )
        .await?;
        let (_, repeat_tag) =
            sql_with_tag(&mut client, "DELETE FROM Staff WHERE name = 'Ada'").await?;
        let remaining = sql(&mut client, "SELECT name FROM Staff").await?;
        let (_, self_tag) =
            sql_with_tag(&mut client, "DELETE FROM Staff WHERE name = 'Dana'").await?;
        let after_self = sql(&mut client, "SELECT name FROM Staff").await?;
        sql(
            &mut client,
            "CREATE TABLE East (name TEXT REFERENCES West(name) ON DELETE CASCADE)",
        )
        .await?;
        sql(
            &mut client,
            "CREATE TABLE West (name TEXT REFERENCES East(name) ON DELETE CASCADE)",
        )
        .await?;
        for table in ["East", "West"] {
            sql(
                &mut client,
                &format!("INSERT INTO {table} (name) VALUES ('gone'), ('keep')"),
            )
            .await?;
        }
        let (_, cycle_tag) =
            sql_with_tag(&mut client, "DELETE FROM East WHERE name = 'gone'").await?;
        let left = sql(&mut client, "SELECT name FROM East").await?;
        let right = sql(&mut client, "SELECT name FROM West").await?;
        // Two different predicates on Branch select different rows with
        // the same name. Both schedule Leaf.parent = 'shared'; neither
        // branch is an ancestor of the other.
        for query in [
            "CREATE TABLE Trunk (name TEXT)",
            "CREATE TABLE Branch (name TEXT, a TEXT REFERENCES Trunk(name) ON DELETE CASCADE, \
             b TEXT REFERENCES Trunk(name) ON DELETE CASCADE)",
            "CREATE TABLE Leaf (parent TEXT REFERENCES Branch(name) ON DELETE CASCADE, label TEXT)",
            "INSERT INTO Trunk (name) VALUES ('gone'), ('keep'), ('other')",
            "INSERT INTO Branch (name, a, b) VALUES ('shared', 'gone', 'keep'), \
             ('shared', 'keep', 'gone'), ('x', 'gone', 'gone'), ('y', 'keep', 'gone'), \
             (NULL, 'gone', 'keep'), ('other', 'other', 'keep')",
            "INSERT INTO Leaf (parent, label) VALUES ('shared', 'shared'), ('x', 'x'), \
             ('y', 'y'), ('other', 'other'), ('null', 'null'), (NULL, 'unlinked')",
            "CREATE TABLE Node (name TEXT, parent TEXT REFERENCES Node(name) ON DELETE CASCADE)",
            "INSERT INTO Node (name, parent) VALUES ('orphan', 'ghost')",
        ] {
            sql(&mut client, query).await?;
        }
        let (_, trunk_tag) =
            sql_with_tag(&mut client, "DELETE FROM Trunk WHERE name = 'gone'").await?;
        let (_, missing_tag) =
            sql_with_tag(&mut client, "DELETE FROM Node WHERE name = 'ghost'").await?;
        let orphans = sql(&mut client, "SELECT name FROM Node").await?;
        // Discovery must see the uncommitted parent. Deleting its two
        // children must see the new child and roll back the old one's removal.
        sql(&mut client, "BEGIN").await?;
        sql(
            &mut client,
            "INSERT INTO Node (name, parent) VALUES ('ghost', NULL), ('new', 'ghost')",
        )
        .await?;
        let (_, staged_tag) =
            sql_with_tag(&mut client, "DELETE FROM Node WHERE name = 'ghost'").await?;
        let staged_nodes = sql(&mut client, "SELECT name FROM Node").await?;
        sql(&mut client, "ROLLBACK").await?;
        Ok(CycleResult {
            deleted: deleted.column(),
            staff: staff.column(),
            repeat_tag,
            remaining: remaining.column(),
            self_tag,
            after_self: after_self.column(),
            cycle_tag,
            left: left.column(),
            right: right.column(),
            trunk_tag,
            trunks: sql(&mut client, "SELECT name FROM Trunk ORDER BY name")
                .await?
                .column(),
            // Every fixture has a non-null `a`, including the row with a null name.
            branches: sql(&mut client, "SELECT a FROM Branch").await?.column(),
            leaves: sql(&mut client, "SELECT label FROM Leaf ORDER BY label")
                .await?
                .column(),
            missing_tag,
            orphans: orphans.column(),
            staged_tag,
            staged_nodes: staged_nodes.column(),
            restored_nodes: sql(&mut client, "SELECT name FROM Node").await?.column(),
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk", "defra.pg_compat.cascade.parents")]
fn a_cyclic_cascade_preserves_the_requested_delete() {
    testo::action::execute::<State, Cycle, Cycle>(State::default(), &[ActionInstance::Sync(Cycle)]);
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Selections;

impl Action for Selections {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let results = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let expected: &[(&[u8], &[&str])] = &[
            (b"DELETE 1\0", &["a", "b", "c", "d", "e", "f", "g", "h"]),
            (b"DELETE 1\0", &["b", "c", "d", "e", "f", "g", "h"]),
            (b"DELETE 0\0", &["b", "c", "d", "e", "f", "g", "h"]),
            (b"DELETE 1\0", &["d", "e", "f", "g", "h"]),
            (b"DELETE 1\0", &["e", "f", "g", "h"]),
            (b"DELETE 2\0", &["g", "h"]),
            (b"DELETE 2\0", &[]),
        ];
        assert_eq!(results.len(), expected.len());
        for ((tag, labels), &(expected_tag, expected_labels)) in results.into_iter().zip(expected) {
            assert_eq!(tag, expected_tag);
            assert_eq!(labels, expected_labels);
        }
    }
}

impl Session for Selections {
    type Output = Vec<(Vec<u8>, Vec<String>)>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        // The escaped name is both a root filter and a manager key. Its
        // report leads to another table, so discovery must escape it too.
        let quoted = "A\"B\\C\nD";
        sql(
            &mut client,
            "CREATE TABLE Staff (name TEXT, team TEXT, \
             manager TEXT REFERENCES Staff(name) ON DELETE CASCADE)",
        )
        .await?;
        sql(
            &mut client,
            "CREATE TABLE Badge (owner TEXT REFERENCES Staff(name) ON DELETE CASCADE, label TEXT)",
        )
        .await?;
        sql(
            &mut client,
            &format!(
                "INSERT INTO Staff (name, team, manager) VALUES \
                 ('both', 'cut', 'x'), ('byid', 'keep', 'x'), ('{quoted}', 'keep', 'x'), \
                 ('report', 'keep', '{quoted}'), ('except', 'cut', 'y'), \
                 ('one', 'keep', 'x'), ('two', 'keep', 'x'), ('three', 'keep', 'x'), \
                 ('four', 'keep', 'x')"
            ),
        )
        .await?;
        sql(
            &mut client,
            &format!(
                "INSERT INTO Badge (owner, label) VALUES \
                 ('both', 'z'), ('byid', 'a'), ('{quoted}', 'b'), ('report', 'c'), \
                 ('except', 'd'), ('one', 'e'), ('two', 'f'), ('three', 'g'), ('four', 'h')"
            ),
        )
        .await?;
        let ids = sql(&mut client, "SELECT _docID FROM Staff WHERE name = 'byid'")
            .await?
            .column();
        let [id] = ids.as_slice() else {
            return Err(std::io::Error::other(format!(
                "expected one Staff ID for byid, got {ids:?}"
            ))
            .into());
        };
        let by_id = format!("DELETE FROM Staff WHERE _docID = '{id}'");
        let mut results = Vec::new();
        for statement in [
            "DELETE FROM Staff WHERE team = 'cut' AND manager = 'x'",
            &by_id,
            &by_id,
            &format!("DELETE FROM Staff WHERE name = '{quoted}'"),
            "DELETE FROM Staff WHERE manager != 'x'",
            "DELETE FROM Staff WHERE name IN ('one', 'two')",
            "DELETE FROM Staff",
        ] {
            let (_, tag) = sql_with_tag(&mut client, statement).await?;
            let labels = sql(&mut client, "SELECT label FROM Badge ORDER BY label").await?;
            results.push((tag, labels.column()));
        }
        Ok(results)
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
fn a_cascade_follows_only_the_requested_rows() {
    testo::action::execute::<State, Selections, Selections>(
        State::default(),
        &[ActionInstance::Sync(Selections)],
    );
}

#[derive(Clone, Copy, Debug, Serialize)]
struct Dropped;

impl Action for Dropped {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let left = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        assert!(left.is_empty(), "{left:?}");
    }
}

impl Session for Dropped {
    type Output = Vec<String>;

    async fn exchange(
        self,
        mut client: TcpStream,
        _: std::net::SocketAddr,
    ) -> Result<Self::Output, WireError> {
        for statement in [
            "CREATE TABLE Root (name TEXT)",
            "CREATE TABLE Gone (owner TEXT REFERENCES Root(name) ON DELETE CASCADE)",
            "CREATE TABLE Kept (owner TEXT REFERENCES Root(name) ON DELETE CASCADE)",
            "INSERT INTO Root (name) VALUES ('a')",
            "INSERT INTO Kept (owner) VALUES ('a')",
            "DROP TABLE Gone",
        ] {
            sql(&mut client, statement).await?;
        }
        // A reference of a table that no longer exists is not followed: the
        // walk neither reads nor deletes it, and the rest of the walk runs.
        let (_, tag) = sql_with_tag(&mut client, "DELETE FROM Root").await?;
        assert_eq!(tag, b"DELETE 1\0");
        let mut left = sql(&mut client, "SELECT name FROM Root").await?.column();
        left.extend(sql(&mut client, "SELECT owner FROM Kept").await?.column());
        Ok(left)
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
fn a_cascade_does_not_follow_a_reference_of_a_dropped_table() {
    testo::action::execute::<State, Dropped, Dropped>(
        State::default(),
        &[ActionInstance::Sync(Dropped)],
    );
}
