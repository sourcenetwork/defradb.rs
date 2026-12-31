//! The rules a `CREATE TABLE` declares are applied to the writes after it.

use std::net::SocketAddr;

use integration_test::test_case::State;
use nuclei::net::TcpStream;
use serde::Serialize;
use testo::prelude::*;

use super::script::{columns, drive, execute, fails, indexes, ok, refused, refused_with, rows};
use super::{sql, WireError};

#[derive(Clone, Copy, Debug, Serialize)]
enum Scenario {
    Duplicates,
    AtomicInsert,
    RepeatedNulls,
    Required,
    Defaults,
    Names,
    Refusals,
    IfNotExists,
    Catalog,
    DefaultText,
    Unsupported,
    Types,
}

impl Action for Scenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        match self {
            Self::Duplicates => drive(state, duplicates),
            Self::AtomicInsert => drive(state, atomic_insert),
            Self::RepeatedNulls => drive(state, repeated_nulls),
            Self::Required => drive(state, required),
            Self::Defaults => drive(state, defaults),
            Self::Names => drive(state, names),
            Self::Refusals => drive(state, refusals),
            Self::IfNotExists => drive(state, if_not_exists),
            Self::Catalog => drive(state, catalog),
            Self::DefaultText => drive(state, default_text),
            Self::Unsupported => drive(state, unsupported),
            Self::Types => drive(state, types),
        }
    }
}

const UNIQUE: &str = "violates unique index";

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_duplicate_key_is_refused_by_every_write() {
    execute(Scenario::Duplicates);
}

async fn duplicates(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Acct (id INTEGER PRIMARY KEY, email TEXT UNIQUE, name TEXT)",
    )
    .await;
    ok(
        client,
        "INSERT INTO Acct (id, email, name) VALUES (1, 'a@x', 'A'), (2, 'b@x', 'B')",
    )
    .await;
    let before = rows(client, "SELECT id, email, name FROM Acct").await;
    assert_eq!(before, ["1,a@x,A", "2,b@x,B"]);

    for write in [
        "INSERT INTO Acct (id, email, name) VALUES (1, 'c@x', 'C')",
        "INSERT INTO Acct (id, email, name) VALUES (3, 'a@x', 'C')",
        "INSERT INTO Acct (id, email, name) VALUES (3, 'c@x', 'C'), (1, 'd@x', 'D')",
        "INSERT INTO Acct (id, email, name) VALUES (3, 'a@x', 'C') \
         ON CONFLICT (id) DO UPDATE SET name = 'C'",
    ] {
        refused(client, write, "23505", UNIQUE).await;
    }
    for update in [
        "UPDATE Acct SET id = 1 WHERE id = 2",
        "UPDATE Acct SET email = 'a@x' WHERE id = 2",
        "INSERT INTO Acct (id, email, name) VALUES (2, 'a@x', 'B') \
         ON CONFLICT (id) DO UPDATE SET email = 'a@x'",
    ] {
        refused(client, update, "23505", UNIQUE).await;
    }
    assert_eq!(
        rows(client, "SELECT id, email, name FROM Acct").await,
        before,
        "a refused write changed a row"
    );

    // A key over several columns is a duplicate only as a whole.
    ok(
        client,
        "CREATE TABLE Seat (room TEXT, slot INTEGER, who TEXT, PRIMARY KEY (room, slot))",
    )
    .await;
    ok(
        client,
        "INSERT INTO Seat (room, slot, who) VALUES ('r', 1, 'a'), ('r', 2, 'b'), ('s', 1, 'c')",
    )
    .await;
    refused(
        client,
        "INSERT INTO Seat (room, slot, who) VALUES ('r', 1, 'd')",
        "23505",
        UNIQUE,
    )
    .await;
    refused(
        client,
        "UPDATE Seat SET slot = 1 WHERE room = 'r' AND slot = 2",
        "23505",
        UNIQUE,
    )
    .await;
    assert_eq!(rows(client, "SELECT room, slot FROM Seat").await.len(), 3);

    ok(
        client,
        "CREATE TABLE Pair (a TEXT, b TEXT, c INTEGER, CONSTRAINT pair_ab UNIQUE (a, b))",
    )
    .await;
    ok(
        client,
        "INSERT INTO Pair (a, b, c) VALUES ('x', 'y', 1), ('x', 'z', 1), ('w', 'y', 1)",
    )
    .await;
    refused(
        client,
        "INSERT INTO Pair (a, b, c) VALUES ('x', 'y', 2)",
        "23505",
        UNIQUE,
    )
    .await;
    refused(
        client,
        "INSERT INTO Pair (a, b, c) VALUES ('w', 'y', 1)",
        "23505",
        "already exists",
    )
    .await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_multi_row_insert_with_a_duplicate_stores_nothing() {
    execute(Scenario::AtomicInsert);
}

async fn atomic_insert(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Pk (id INTEGER PRIMARY KEY, v TEXT)").await;
    ok(client, "INSERT INTO Pk (id, v) VALUES (1, 'one')").await;
    refused(
        client,
        "INSERT INTO Pk (id, v) VALUES (2, 'two'), (3, 'three'), (3, 'again')",
        "23505",
        UNIQUE,
    )
    .await;
    refused(
        client,
        "INSERT INTO Pk (id, v) VALUES (4, 'four'), (1, 'dup')",
        "23505",
        UNIQUE,
    )
    .await;
    assert_eq!(rows(client, "SELECT id, v FROM Pk").await, ["1,one"]);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn repeated_nulls_are_accepted_by_a_unique_column() {
    execute(Scenario::RepeatedNulls);
}

async fn repeated_nulls(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Tag (id INTEGER PRIMARY KEY, k TEXT UNIQUE)",
    )
    .await;
    ok(
        client,
        "INSERT INTO Tag (id, k) VALUES (1, NULL), (2, NULL), (3, 'x')",
    )
    .await;
    ok(client, "INSERT INTO Tag (id) VALUES (4)").await;
    assert_eq!(
        rows(client, "SELECT id, k FROM Tag").await,
        ["1,~", "2,~", "3,x", "4,~"]
    );
    refused(
        client,
        "INSERT INTO Tag (id, k) VALUES (5, 'x')",
        "23505",
        UNIQUE,
    )
    .await;

    ok(
        client,
        "CREATE TABLE Part (a TEXT, b TEXT, c INTEGER, UNIQUE (a, b))",
    )
    .await;
    ok(
        client,
        "INSERT INTO Part (a, b, c) VALUES ('x', NULL, 1), ('x', NULL, 2), (NULL, 'y', 1), (NULL, 'y', 2)",
    )
    .await;
    assert_eq!(rows(client, "SELECT a, b FROM Part").await.len(), 4);
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_null_or_missing_required_value_is_refused() {
    execute(Scenario::Required);
}

async fn required(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Person (id INTEGER PRIMARY KEY, name TEXT NOT NULL, nick TEXT)",
    )
    .await;
    ok(client, "INSERT INTO Person (id, name) VALUES (1, 'Ada')").await;

    refused(
        client,
        "INSERT INTO Person (id, name) VALUES (NULL, 'x')",
        "23502",
        "Name: id",
    )
    .await;
    refused(
        client,
        "INSERT INTO Person (id, nick) VALUES (2, 'n')",
        "23502",
        "value not provided for non-nillable field. Name: name",
    )
    .await;
    refused(
        client,
        "INSERT INTO Person (id, name) VALUES (2, NULL)",
        "23502",
        "null value provided for non-nillable field. Name: name",
    )
    .await;
    refused(
        client,
        "INSERT INTO Person (id, name) VALUES (3, 'ok'), (4, NULL)",
        "23502",
        "Name: name",
    )
    .await;
    refused(
        client,
        "UPDATE Person SET name = NULL WHERE id = 1",
        "23502",
        "update error: invalid document: null value provided for non-nillable field. Name: name",
    )
    .await;
    refused(
        client,
        "UPDATE Person SET id = NULL WHERE id = 1",
        "23502",
        "Name: id",
    )
    .await;
    // A column that may be null still may.
    ok(client, "UPDATE Person SET nick = NULL WHERE id = 1").await;
    assert_eq!(
        rows(client, "SELECT id, name, nick FROM Person").await,
        ["1,Ada,~"],
        "a refused write changed a row, or stored one"
    );
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_default_fills_an_omitted_column_only() {
    execute(Scenario::Defaults);
}

async fn defaults(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Job (id INTEGER PRIMARY KEY, status TEXT DEFAULT 'new', \
         tries INTEGER NOT NULL DEFAULT 3, ratio DOUBLE PRECISION DEFAULT -1.5, \
         live BOOLEAN DEFAULT TRUE, note TEXT DEFAULT NULL)",
    )
    .await;
    ok(client, "INSERT INTO Job (id) VALUES (1)").await;
    ok(
        client,
        "INSERT INTO Job (id, status, tries, live) VALUES (2, NULL, 9, FALSE)",
    )
    .await;
    assert_eq!(
        rows(
            client,
            "SELECT id, status, tries, ratio, live, note FROM Job"
        )
        .await,
        ["1,new,3,-1.5,t,~", "2,~,9,-1.5,f,~"],
    );
    refused(
        client,
        "INSERT INTO Job (id, tries) VALUES (3, NULL)",
        "23502",
        "Name: tries",
    )
    .await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn keys_are_named_as_postgresql_names_them() {
    execute(Scenario::Names);
}

async fn names(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Named (a INTEGER, b TEXT, c TEXT, d TEXT, e TEXT UNIQUE, \
         CONSTRAINT any_name PRIMARY KEY (a), UNIQUE (b), CONSTRAINT keep_c UNIQUE (c), \
         UNIQUE (d, a), UNIQUE (e))",
    )
    .await;
    assert_eq!(
        indexes(client, "Named").await,
        [
            "Named_b_key",
            "Named_d_a_key",
            "Named_e_key",
            "Named_e_key1",
            "Named_pkey",
            "keep_c"
        ]
    );

    refused(
        client,
        "CREATE TABLE Other (x INTEGER, CONSTRAINT keep_c UNIQUE (x))",
        "42P07",
        "relation \"keep_c\" already exists",
    )
    .await;
    assert!(fails(client, "SELECT x FROM Other").await);
    refused(
        client,
        "CREATE TABLE Twice (x INTEGER PRIMARY KEY, y INTEGER, PRIMARY KEY (y))",
        "42P16",
        "multiple primary keys for table \"Twice\" are not allowed",
    )
    .await;
    refused(
        client,
        "CREATE TABLE Ghost (x INTEGER, UNIQUE (nope))",
        "42703",
        "column \"nope\" does not exist",
    )
    .await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_rule_that_cannot_be_applied_is_refused_and_creates_nothing() {
    execute(Scenario::Refusals);
}

async fn refusals(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    for (table, columns, fragment) in [
        ("R1", "a INTEGER CHECK (a > 0)", "CHECK"),
        ("R2", "a INTEGER, CHECK (a > 0)", "CHECK"),
        ("R3", "a SERIAL PRIMARY KEY", "SERIAL columns"),
        ("R4", "a BIGSERIAL", "SERIAL columns"),
        (
            "R5",
            "a INTEGER GENERATED ALWAYS AS IDENTITY",
            "GENERATED and IDENTITY columns",
        ),
        (
            "R6",
            "a TEXT DEFAULT now()",
            "DEFAULT now() is not a literal: only a literal that fits the column",
        ),
        (
            "R7",
            "a INTEGER DEFAULT 'x'",
            "does not fit a column of type Int",
        ),
        (
            "R8",
            "a TEXT, UNIQUE NULLS NOT DISTINCT (a)",
            "UNIQUE NULLS NOT DISTINCT",
        ),
    ] {
        let statement = format!("CREATE TABLE {table} ({columns})");
        let response = sql(client, &statement).await;
        refused_with(response, &statement, "0A000", fragment);
        assert!(
            fails(client, &format!("SELECT a FROM {table}")).await,
            "{statement} created its table"
        );
    }
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn create_table_if_not_exists_leaves_an_existing_table() {
    execute(Scenario::IfNotExists);
}

async fn if_not_exists(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(client, "CREATE TABLE Keep (id INTEGER PRIMARY KEY, v TEXT)").await;
    ok(client, "INSERT INTO Keep (id, v) VALUES (1, 'one')").await;
    ok(
        client,
        "CREATE TABLE IF NOT EXISTS Keep (id INTEGER, v TEXT UNIQUE, w TEXT)",
    )
    .await;
    refused(
        client,
        "CREATE TABLE Keep (id INTEGER)",
        "42P07",
        "relation \"Keep\" already exists",
    )
    .await;
    assert_eq!(indexes(client, "Keep").await, ["Keep_pkey"]);
    assert!(
        fails(client, "SELECT w FROM Keep").await,
        "a column was added"
    );
    refused(
        client,
        "INSERT INTO Keep (id, v) VALUES (1, 'again')",
        "23505",
        UNIQUE,
    )
    .await;
    ok(client, "INSERT INTO Keep (id, v) VALUES (2, 'one')").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.definition")]
fn the_catalog_reports_the_rules_of_the_definitions() {
    execute(Scenario::Catalog);
}

async fn catalog(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Todo (session_id TEXT, position INTEGER, body TEXT NOT NULL, \
         PRIMARY KEY (session_id, position))",
    )
    .await;
    ok(client, "CREATE TABLE Loose (a TEXT, b TEXT)").await;
    assert_eq!(
        columns(client, "Todo").await,
        ["body,NO", "position,NO", "session_id,NO"]
    );
    assert_eq!(columns(client, "Loose").await, ["a,YES", "b,YES"]);
    let key = "SELECT a.attname FROM pg_catalog.pg_index i \
               JOIN pg_catalog.pg_attribute a \
                 ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
               WHERE i.indrelid = 'Todo'::regclass AND i.indisprimary";
    let in_key_order: Vec<String> = ok(client, key)
        .await
        .rows
        .into_iter()
        .map(|row| row[0].clone().unwrap())
        .collect();
    assert_eq!(in_key_order, ["session_id", "position"]);
    assert!(ok(
        client,
        &key.replace("'Todo'::regclass", "'Loose'::regclass")
    )
    .await
    .rows
    .is_empty());
    assert_eq!(indexes(client, "Todo").await, ["Todo_pkey"]);
    assert!(indexes(client, "Loose").await.is_empty());
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_default_is_stored_as_the_value_it_says() {
    execute(Scenario::DefaultText);
}

async fn default_text(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Dn (id INTEGER PRIMARY KEY, a DOUBLE PRECISION DEFAULT .5, \
         b DOUBLE PRECISION DEFAULT 1., c DOUBLE PRECISION DEFAULT '+1.5', \
         d DOUBLE PRECISION DEFAULT '01.5', e INTEGER DEFAULT '7', f SMALLINT DEFAULT 2, \
         g TEXT DEFAULT 'UTC_NOW', h TIMESTAMP DEFAULT '2024-01-02 03:04:05', \
         i TEXT DEFAULT 5::INTEGER, j INTEGER DEFAULT 1., k TEXT DEFAULT -(-1), \
         l TEXT DEFAULT ' 007 '::INTEGER, m TEXT DEFAULT 't'::BOOLEAN, \
         n TEXT DEFAULT '2024-01-02'::DATE, o INTEGER DEFAULT -(-3))",
    )
    .await;
    ok(client, "INSERT INTO Dn (id) VALUES (1)").await;
    // A cast converts the literal, and the column stores what it gave.
    assert_eq!(
        rows(client, "SELECT j, k, l, m, n, o FROM Dn").await,
        ["1,1,7,true,2024-01-02T00:00:00Z,3"]
    );
    assert_eq!(
        rows(client, "SELECT id, a, b, c, d, e, f, g, i FROM Dn").await,
        ["1,0.5,1.0,1.5,1.5,7,2,UTC_NOW,5"]
    );
    assert_eq!(
        rows(client, "SELECT h FROM Dn").await,
        ["2024-01-02T03:04:05Z"]
    );
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_default_or_option_that_is_not_applied_is_refused() {
    execute(Scenario::Unsupported);
}

async fn unsupported(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    for (statement, fragment) in [
        (
            "CREATE TABLE U1 (a TIMESTAMP DEFAULT 'nope')",
            "does not fit a column of type DateTime",
        ),
        (
            "CREATE TABLE U2 (a TIMESTAMP DEFAULT 'UTC_NOW')",
            "does not fit a column of type DateTime",
        ),
        (
            "CREATE TABLE U3 (a JSON DEFAULT '{bad')",
            "does not fit a column of type JSON",
        ),
        (
            "CREATE TABLE U4 (a INTEGER DEFAULT 2.5::INTEGER)",
            "does not fit a column of type Int",
        ),
        (
            "CREATE TABLE U4b (a TEXT DEFAULT 2.5::INTEGER)",
            "does not fit the type INTEGER it is cast to",
        ),
        (
            "CREATE TABLE U5 (a INTEGER DEFAULT 'x'::TEXT)",
            "does not fit a column of type Int",
        ),
        (
            "CREATE TABLE U5b (a INTEGER DEFAULT 't'::BOOLEAN)",
            "does not fit a column of type Int",
        ),
        (
            "CREATE TABLE U6 (a INTEGER DEFAULT 1 DEFAULT 2)",
            "more than one DEFAULT",
        ),
        (
            "CREATE TABLE U7 (a INTEGER PRIMARY KEY PRIMARY KEY)",
            "more than one PRIMARY KEY",
        ),
        (
            "CREATE TABLE U8 (a INTEGER NOT NULL NULL)",
            "conflicting NULL and NOT NULL",
        ),
        (
            "CREATE TABLE U9 (a TEXT UNIQUE NULLS NOT DISTINCT)",
            "UNIQUE NULLS NOT DISTINCT",
        ),
        (
            "CREATE TABLE U10 (a INTEGER, UNIQUE (a) DEFERRABLE INITIALLY DEFERRED)",
            "a deferrable constraint",
        ),
        (
            "CREATE TABLE U11 (a INTEGER UNIQUE DEFERRABLE)",
            "a deferrable constraint",
        ),
        ("CREATE TABLE U12 (a INTEGER) INHERITS (U1)", "INHERITS"),
        (
            "CREATE TABLE U13 (a INTEGER) PARTITION BY RANGE (a)",
            "PARTITION BY",
        ),
        (
            "CREATE TABLE U14 (a TEXT COLLATE \"en_US\")",
            "the collation \"en_US\"",
        ),
        ("CREATE TABLE U15 (a INTEGER[])", "array column types"),
        ("CREATE TABLE other.U16 (a INTEGER)", "the schema \"other\""),
        (
            "CREATE TABLE U17 (a INTEGER CONSTRAINT u1 UNIQUE CONSTRAINT u2 UNIQUE)",
            "more than one UNIQUE",
        ),
        (
            "CREATE TABLE U18 (a INTEGER REFERENCES Nowhere (id) REFERENCES Nowhere (id))",
            "more than one REFERENCES",
        ),
        (
            "CREATE TABLE U19 (a INTEGER UNIQUE NOT ENFORCED)",
            "NOT ENFORCED",
        ),
        ("CREATE TABLE U20 (a INTEGER) ON COMMIT DROP", "ON COMMIT"),
        (
            "CREATE TABLE U21 (a TEXT COLLATE other.\"C\")",
            "the collation other.\"C\"",
        ),
    ] {
        refused(client, statement, "0A000", fragment).await;
    }
    for table in (1..=21)
        .map(|number| format!("U{number}"))
        .chain(["U4b".to_owned(), "U5b".to_owned()])
    {
        assert!(
            fails(client, &format!("SELECT a FROM {table}")).await,
            "{table} was created"
        );
    }
    ok(
        client,
        "CREATE TABLE Ok1 (a TEXT COLLATE \"C\", b TEXT COLLATE \"default\")",
    )
    .await;
    ok(client, "CREATE TABLE Ok2 (a INTEGER UNIQUE NOT DEFERRABLE)").await;
    ok(client, "DROP TABLE Ok1 RESTRICT").await;
    // Options that change no result are accepted and have no effect.
    ok(
        client,
        "CREATE TABLE Ok3 (a TEXT COLLATE pg_catalog.\"default\") WITH (fillfactor = 70)",
    )
    .await;
    ok(client, "CREATE INDEX CONCURRENTLY ok3_a ON Ok3 (a)").await;
    // A syntax error is one, whatever else the statement says.
    refused(
        client,
        "CREATE TABLE E1 (a INTEGER UNIQUE NOT DEFERRABLE, )",
        "42601",
        "",
    )
    .await;
    refused(client, "CREATE TABLE E2 (inherits INTEGER, )", "42601", "").await;
    Ok(())
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn small_integers_are_integers_and_other_types_are_stored_as_text() {
    execute(Scenario::Types);
}

async fn types(mut client: TcpStream, _: SocketAddr) -> Result<(), WireError> {
    let client = &mut client;
    ok(
        client,
        "CREATE TABLE Ty (id INTEGER PRIMARY KEY, small INT2, wide BIGINT, \
         label VARCHAR(3), ident UUID, amount NUMERIC(10, 2))",
    )
    .await;
    ok(
        client,
        "INSERT INTO Ty (id, small, wide, label, ident, amount) \
         VALUES (1, 7, 9000000000, 'abcdef', '123e4567-e89b-12d3-a456-426614174000', '12.50')",
    )
    .await;
    assert_eq!(
        rows(
            client,
            "SELECT id, small, wide, label, ident, amount FROM Ty"
        )
        .await,
        ["1,7,9000000000,abcdef,123e4567-e89b-12d3-a456-426614174000,12.50"]
    );
    refused(
        client,
        "INSERT INTO Ty (id, small) VALUES (2, 'x')",
        "42601",
        "invalid integer: x",
    )
    .await;
    Ok(())
}
