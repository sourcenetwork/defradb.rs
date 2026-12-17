use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::{read_message, run_session, send_query, sql, sql_with_tag, Session, WireError};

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

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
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
            deleted,
            staff,
            repeat_tag,
            remaining,
            self_tag,
            after_self,
            cycle_tag,
            left,
            right,
            trunk_tag,
            trunks: sql(&mut client, "SELECT name FROM Trunk ORDER BY name").await?,
            // Every fixture has a non-null `a`, including the row with a null name.
            branches: sql(&mut client, "SELECT a FROM Branch").await?,
            leaves: sql(&mut client, "SELECT label FROM Leaf ORDER BY label").await?,
            missing_tag,
            orphans,
            staged_tag,
            staged_nodes,
            restored_nodes: sql(&mut client, "SELECT name FROM Node").await?,
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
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

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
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
        let ids = sql(&mut client, "SELECT _docID FROM Staff WHERE name = 'byid'").await?;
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
            results.push((tag, labels));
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
struct Failures;

struct FailureResult {
    discovery: Result<Vec<String>, WireError>,
    first_roots: Vec<String>,
    staged_error: Result<Vec<String>, WireError>,
    staged_roots: Vec<String>,
    rolled_back: Vec<String>,
    commit_error: Result<Vec<String>, WireError>,
    commit_tag: Vec<u8>,
    after_commit: Result<Vec<String>, WireError>,
    committed_roots: Vec<String>,
    deletion: Result<Vec<String>, WireError>,
    second_roots: Vec<String>,
    earlier_leaves: Vec<String>,
    later_leaves: Vec<String>,
}

impl Action for Failures {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        let result = state
            .block_on(edge.spawn(run_session(edge.clone(), *self)))
            .unwrap();
        let Err(WireError::Server(discovery)) = result.discovery else {
            panic!("expected discovery to fail on the missing intermediate table");
        };
        let mut fields = discovery.split(|b| *b == 0);
        assert!(fields.clone().any(|field| field == b"CXX000"));
        assert!(
            fields.any(|field| field.starts_with(b"M")
                && String::from_utf8_lossy(field).contains("AbsentBranch")),
            "{discovery:?}"
        );
        assert_eq!(result.first_roots, ["keep"]);
        for response in [result.staged_error, result.commit_error, result.deletion] {
            let Err(WireError::Server(deletion)) = response else {
                panic!("expected the missing leaf delete to report an error");
            };
            let mut fields = deletion.split(|b| *b == 0);
            assert!(fields.clone().any(|field| field == b"CXX000"));
            assert!(
                fields.any(|field| field
                    .strip_prefix(
                        b"MCASCADE delete on AbsentLeaf failed after the root DELETE succeeded: "
                    )
                    .is_some_and(
                        |detail| String::from_utf8_lossy(detail).contains("delete_AbsentLeaf")
                    )),
                "{deletion:?}"
            );
        }
        assert!(result.staged_roots.is_empty());
        assert_eq!(result.rolled_back, ["gone"]);
        assert_eq!(result.commit_tag, b"COMMIT\0");
        let Err(WireError::Server(error)) = result.after_commit else {
            panic!("expected ROLLBACK after COMMIT to find no open transaction");
        };
        assert!(error.split(|b| *b == 0).any(|field| field == b"C25P01"));
        assert!(result.committed_roots.is_empty());
        assert_eq!(result.second_roots, ["auto"]);
        assert_eq!(result.earlier_leaves, ["auto"]);
        assert_eq!(result.later_leaves, ["auto", "gone"]);
    }
}

async fn failed_delete(
    client: &mut TcpStream,
    query: &str,
    expected_status: u8,
) -> Result<Vec<u8>, WireError> {
    send_query(client, query).await?;
    let mut error = Vec::new();
    assert_eq!(read_message(client, &mut error).await?, b'E', "{query}");
    let mut status = Vec::new();
    assert_eq!(read_message(client, &mut status).await?, b'Z', "{query}");
    assert_eq!(status, [expected_status], "{query}");
    Ok(error)
}

impl Session for Failures {
    type Output = FailureResult;

    async fn exchange(self, mut client: TcpStream) -> Result<Self::Output, WireError> {
        // ALTER records the foreign keys even when the named table is absent.
        // Only an intermediate table needs a discovery read of its own.
        for statement in [
            "CREATE TABLE FirstRoot (name TEXT)",
            "INSERT INTO FirstRoot (name) VALUES ('keep')",
            "ALTER TABLE AbsentBranch ADD FOREIGN KEY (owner) REFERENCES FirstRoot(name) ON DELETE CASCADE",
            "ALTER TABLE Tip ADD FOREIGN KEY (owner) REFERENCES AbsentBranch(owner) ON DELETE CASCADE",
            "CREATE TABLE SecondRoot (name TEXT)",
            "INSERT INTO SecondRoot (name) VALUES ('gone')",
            // This child is deleted before AbsentLeaf fails. Autocommit
            // must restore it together with its parent.
            "CREATE TABLE EarlierLeaf (owner TEXT REFERENCES SecondRoot(name) ON DELETE CASCADE)",
            "INSERT INTO EarlierLeaf (owner) VALUES ('gone')",
            "ALTER TABLE AbsentLeaf ADD FOREIGN KEY (owner) REFERENCES SecondRoot(name) ON DELETE CASCADE",
            // Children run in registration order. A walk that continues after
            // AbsentLeaf fails would delete this matching sibling.
            "CREATE TABLE LaterLeaf (owner TEXT REFERENCES SecondRoot(name) ON DELETE CASCADE)",
            "INSERT INTO LaterLeaf (owner) VALUES ('gone')",
        ] {
            sql(&mut client, statement).await?;
        }
        let discovery = sql(&mut client, "DELETE FROM FirstRoot").await;
        sql(&mut client, "BEGIN").await?;
        let failed = failed_delete(&mut client, "DELETE FROM FirstRoot", b'E').await?;
        assert!(failed.split(|b| *b == 0).any(|field| field == b"CXX000"));
        let Err(WireError::Server(aborted)) = sql(&mut client, "SELECT name FROM FirstRoot").await
        else {
            panic!("discovery failure must abort the transaction");
        };
        assert!(aborted.split(|b| *b == 0).any(|field| field == b"C25P02"));
        sql(&mut client, "ROLLBACK").await?;
        let first_roots = sql(&mut client, "SELECT name FROM FirstRoot").await?;
        sql(&mut client, "BEGIN").await?;
        let staged_error = Err(WireError::Server(
            failed_delete(&mut client, "DELETE FROM SecondRoot", b'T').await?,
        ));
        let staged_roots = sql(&mut client, "SELECT name FROM SecondRoot").await?;
        sql(&mut client, "ROLLBACK").await?;
        let rolled_back = sql(&mut client, "SELECT name FROM SecondRoot").await?;
        sql(&mut client, "BEGIN").await?;
        let commit_error = sql(&mut client, "DELETE FROM SecondRoot").await;
        let (_, commit_tag) = sql_with_tag(&mut client, "COMMIT").await?;
        let after_commit = sql(&mut client, "ROLLBACK").await;
        let committed_roots = sql(&mut client, "SELECT name FROM SecondRoot").await?;
        // Use a fresh document ID after committing the deletion of 'gone'.
        sql(&mut client, "INSERT INTO SecondRoot (name) VALUES ('auto')").await?;
        sql(
            &mut client,
            "INSERT INTO EarlierLeaf (owner) VALUES ('auto')",
        )
        .await?;
        sql(&mut client, "INSERT INTO LaterLeaf (owner) VALUES ('auto')").await?;
        let deletion = sql(&mut client, "DELETE FROM SecondRoot").await;
        Ok(FailureResult {
            discovery,
            first_roots,
            staged_error,
            staged_roots,
            rolled_back,
            commit_error,
            commit_tag,
            after_commit,
            committed_roots,
            deletion,
            second_roots: sql(&mut client, "SELECT name FROM SecondRoot").await?,
            earlier_leaves: sql(&mut client, "SELECT owner FROM EarlierLeaf").await?,
            later_leaves: sql(&mut client, "SELECT owner FROM LaterLeaf ORDER BY owner").await?,
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.cascade.walk")]
fn a_cascade_reports_discovery_and_child_errors() {
    testo::action::execute::<State, Failures, Failures>(
        State::default(),
        &[ActionInstance::Sync(Failures)],
    );
}
