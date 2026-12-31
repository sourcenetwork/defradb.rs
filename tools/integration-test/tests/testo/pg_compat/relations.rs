//! The names a statement takes, the relations it may change, and the keys an
//! index is built over.

use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::foreign_key_access::token;
use super::script::{drive, execute, fails, indexes, ok, refused, rows};
use super::WireError;

#[derive(Clone, Copy, Debug, Serialize)]
enum Scenario {
    TableNames,
    DerivedNames,
    Views,
    SameColumns,
    DropMany,
    Dependents,
    TypedKeys,
}

impl Action for Scenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::TableNames => drive(state, table_names),
            Self::DerivedNames => drive(state, derived_names),
            Self::Views => drive(state, views),
            Self::SameColumns => drive(state, same_columns),
            Self::DropMany => drive(state, drop_many),
            Self::Dependents => drive(state, dependents),
            Self::TypedKeys => drive(state, typed_keys),
        }
    }
}

/// Make the collections `sdl` defines over HTTP, as a node without owner lets
/// anyone.
async fn define(http: SocketAddr, sdl: &str) {
    let response = net::http::Client::new(edge::testing::edge())
        .post(format!("http://{http}/api/v0/collections"))
        .header("Content-Type", "text/plain")
        .header(
            "Authorization",
            format!("Bearer {}", token(1, &http.to_string())),
        )
        .body(sdl.to_owned())
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{sdl}: {}",
        response.text().await.unwrap()
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn names_inside_one_table_are_held_once() {
    execute(Scenario::TableNames);
}

async fn table_names(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    for (statement, taken) in [
        (
            "CREATE TABLE Ta (a INTEGER, CONSTRAINT Ta UNIQUE (a))",
            "Ta",
        ),
        (
            "CREATE TABLE Tb (a INTEGER, b INTEGER, CONSTRAINT k UNIQUE (a), CONSTRAINT k UNIQUE (b))",
            "k",
        ),
        (
            "CREATE TABLE Tc (a INTEGER UNIQUE, b INTEGER, CONSTRAINT Tc_a_key UNIQUE (b))",
            "Tc_a_key",
        ),
        (
            "CREATE TABLE Td (a INTEGER, CONSTRAINT Td_pkey UNIQUE (a), PRIMARY KEY (a))",
            "Td_pkey",
        ),
    ] {
        refused(
            client,
            statement,
            "42P07",
            &format!("relation \"{taken}\" already exists"),
        )
        .await;
    }
    for table in ["Ta", "Tb", "Tc", "Td"] {
        assert!(
            fails(client, &format!("SELECT a FROM {table}")).await,
            "{table} was created"
        );
    }
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_derived_name_takes_the_next_number_free_among_existing_relations() {
    execute(Scenario::DerivedNames);
}

async fn derived_names(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Te_a_key (x INTEGER)").await;
    ok(client, "CREATE TABLE Te (a INTEGER UNIQUE)").await;
    assert_eq!(indexes(client, "Te").await, ["Te_a_key1"]);

    ok(client, "CREATE TABLE Tf_a_idx (x INTEGER)").await;
    ok(client, "CREATE TABLE Tf (a INTEGER)").await;
    ok(client, "CREATE INDEX ON Tf (a)").await;
    assert_eq!(indexes(client, "Tf").await, ["Tf_a_idx1"]);

    ok(client, "CREATE TABLE Tg_a_key (x INTEGER)").await;
    ok(client, "CREATE TABLE Tg (a INTEGER)").await;
    ok(client, "ALTER TABLE Tg ADD UNIQUE (a)").await;
    assert_eq!(indexes(client, "Tg").await, ["Tg_a_key1"]);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_view_is_no_table() {
    execute(Scenario::Views);
}

async fn views(mut client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Src (id INTEGER PRIMARY KEY)").await;
    let response = net::http::Client::new(edge::testing::edge())
        .post(format!("http://{http}/api/v0/view"))
        .header(
            "Authorization",
            format!("Bearer {}", token(1, &http.to_string())),
        )
        .json(&serde_json::json!({ "Query": "Src { id }", "SDL": "type Vw { id: Int }" }))
        .send()
        .await
        .unwrap();
    assert!(
        response.status().is_success(),
        "{}",
        response.text().await.unwrap()
    );
    for (statement, message) in [
        ("DROP TABLE Vw", "\"Vw\" is not a table"),
        (
            "CREATE INDEX vw_id ON Vw (id)",
            "\"Vw\" is not a table or materialized view",
        ),
        (
            "ALTER TABLE Vw ADD COLUMN extra TEXT",
            "\"Vw\" is not a table",
        ),
    ] {
        refused(client, statement, "42809", message).await;
    }
    ok(client, "DROP TABLE IF EXISTS Src").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_second_index_over_the_same_columns_is_not_supported() {
    execute(Scenario::SameColumns);
}

async fn same_columns(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE S (a INTEGER, b TEXT)").await;
    ok(client, "CREATE INDEX s_a ON S (a)").await;
    refused(
        client,
        "CREATE INDEX s_a_again ON S (a)",
        "0A000",
        "the index \"s_a\" of table \"S\" already covers the columns (a)",
    )
    .await;
    ok(client, "CREATE UNIQUE INDEX s_b ON S (b)").await;
    refused(
        client,
        "ALTER TABLE S ADD CONSTRAINT s_b_other UNIQUE (b)",
        "0A000",
        "the index \"s_b\" of table \"S\" already covers the columns (b)",
    )
    .await;
    assert_eq!(indexes(client, "S").await, ["s_a", "s_b"]);
    // Another combination, or the same columns made unique, is another index.
    ok(client, "CREATE INDEX s_ab ON S (a, b)").await;
    ok(client, "CREATE UNIQUE INDEX s_a_unique ON S (a)").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn drop_table_drops_every_table_it_names_or_none() {
    execute(Scenario::DropMany);
}

async fn drop_many(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Da (id INTEGER PRIMARY KEY)").await;
    ok(client, "CREATE TABLE Db (id INTEGER PRIMARY KEY)").await;
    ok(client, "INSERT INTO Da (id) VALUES (1)").await;
    ok(client, "INSERT INTO Db (id) VALUES (2)").await;
    refused(
        client,
        "DROP TABLE Da, Missing, Db",
        "42P01",
        "table \"Missing\" does not exist",
    )
    .await;
    assert_eq!(rows(client, "SELECT id FROM Da").await, ["1"]);
    assert_eq!(rows(client, "SELECT id FROM Db").await, ["2"]);
    ok(client, "DROP TABLE IF EXISTS Da, Missing, Db, Da").await;
    assert!(fails(client, "SELECT id FROM Da").await);
    assert!(fails(client, "SELECT id FROM Db").await);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_table_other_tables_depend_on_is_not_dropped() {
    execute(Scenario::Dependents);
}

async fn dependents(mut client: TcpStream, http: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    define(
        http,
        "type Author { name: String books: [Book] } type Book { title: String author: Author }",
    )
    .await;
    ok(client, "INSERT INTO Author (name) VALUES ('Ada')").await;
    refused(
        client,
        "DROP TABLE Author",
        "2BP01",
        "cannot drop table \"Author\" because other objects depend on it",
    )
    .await;
    // CASCADE would drop the relation too, which a collection cannot do.
    refused(
        client,
        "DROP TABLE Author CASCADE",
        "0A000",
        "DROP TABLE ... CASCADE of table \"Author\"",
    )
    .await;
    assert_eq!(rows(client, "SELECT name FROM Author").await, ["Ada"]);
    // With nothing depending on it, CASCADE drops what RESTRICT does.
    ok(client, "DROP TABLE Author, Book CASCADE").await;
    assert!(fails(client, "SELECT name FROM Author").await);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_unique_index_compares_the_values_not_their_text() {
    execute(Scenario::TypedKeys);
}

async fn typed_keys(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Kx (id INTEGER PRIMARY KEY, a TEXT, b TEXT)",
    )
    .await;
    ok(
        client,
        "INSERT INTO Kx (id, a, b) VALUES (1, 'x, y', 'z'), (2, 'x', 'y, z')",
    )
    .await;
    ok(client, "CREATE UNIQUE INDEX kx_ab ON Kx (a, b)").await;

    // The rows are read a page at a time: a repeat on a later page is found.
    ok(
        client,
        "CREATE TABLE Big (id INTEGER PRIMARY KEY, v INTEGER)",
    )
    .await;
    let values: Vec<String> = (0..1100)
        .map(|id| format!("({id}, {})", if id == 1050 { 0 } else { id }))
        .collect();
    ok(
        client,
        &format!("INSERT INTO Big (id, v) VALUES {}", values.join(", ")),
    )
    .await;
    refused(
        client,
        "CREATE UNIQUE INDEX big_v ON Big (v)",
        "23505",
        "could not create unique index \"big_v\": key (v)=(0) is duplicated",
    )
    .await;
    assert_eq!(indexes(client, "Big").await, ["Big_pkey"]);

    // Keys are compared as the index keys them: one instant written in two
    // zones, and the two zeros, are one key. Inside a transaction the check
    // here is the only one before the commit.
    ok(
        client,
        "CREATE TABLE Tm (id INTEGER PRIMARY KEY, t TIMESTAMP, f DOUBLE PRECISION)",
    )
    .await;
    ok(
        client,
        "INSERT INTO Tm (id, t, f) VALUES (1, '2020-01-01T01:00:00+01:00', -0.0), \
         (2, '2020-01-01T00:00:00Z', 0.0)",
    )
    .await;
    for (index, column) in [("tm_t", "t"), ("tm_f", "f")] {
        ok(client, "BEGIN").await;
        refused(
            client,
            &format!("CREATE UNIQUE INDEX {index} ON Tm ({column})"),
            "23505",
            "is duplicated",
        )
        .await;
        ok(client, "ROLLBACK").await;
    }
    assert_eq!(indexes(client, "Tm").await, ["Tm_pkey"]);
    Ok(())
}
