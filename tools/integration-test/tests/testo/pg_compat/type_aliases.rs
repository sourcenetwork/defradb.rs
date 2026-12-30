use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

use super::run_session;

#[derive(Clone, Copy, Debug, Serialize)]
struct TypeAliases;

impl Action for TypeAliases {
    type TState = State;

    fn execute(&self, state: &mut State) {
        const SQL: &[&str] = &[
            "CREATE TABLE LongTypes (active BOOLEAN, points SMALLINT, marker INTEGER, label TEXT)",
            "CREATE TABLE ShortTypes (active BOOL, points INT2, marker INT4, label TEXT)",
            "INSERT INTO LongTypes (active, points, marker, label) VALUES (true, 4, 7, 'ok')",
            "INSERT INTO ShortTypes (active, points, marker, label) VALUES (true, 4, 7, 'ok')",
            "SELECT active, points, marker, label FROM LongTypes",
            "SELECT active, points, marker, label FROM ShortTypes",
        ];
        let edge = edge::testing::edge();
        let replies = state
            .block_on(edge.spawn(run_session(edge.clone(), (SQL, &[] as &[&str]))))
            .unwrap();
        for (statement, reply) in SQL.iter().zip(&replies) {
            assert!(reply.is_ok(), "{statement}: {reply:?}");
        }
        let long = replies[4].as_ref().unwrap();
        let short = replies[5].as_ref().unwrap();
        assert_eq!(
            long.fields,
            [
                ("active", 16),
                ("points", 20),
                ("marker", 20),
                ("label", 25)
            ]
            .map(|(name, oid)| (name.to_owned(), oid))
        );
        assert_eq!(short.fields, long.fields);
        assert_eq!(long.rows.len(), 1);
        assert_eq!(short.rows, long.rows);
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.ddl_aliases")]
fn short_column_types_match_their_long_forms() {
    testo::action::execute::<State, TypeAliases, TypeAliases>(
        State::default(),
        &[ActionInstance::Sync(TypeAliases)],
    );
}
