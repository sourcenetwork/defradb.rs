use rapidhash::HashMapExt;
use schema::ScalarKind;

use super::*;
use crate::error::PgCompatError;

// ── SELECT tests ──

#[test]
fn simple_select_all() {
    let stmt = sql_to_graphql("SELECT name, age FROM User").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { User { name age } }".into())
    );
}

#[test]
fn select_with_where() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE age > 25").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { User(filter: {age: {_gt: 25}}) { name } }".into())
    );
}

#[test]
fn select_with_order() {
    let stmt = sql_to_graphql("SELECT name FROM User ORDER BY name").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { User(order: {name: ASC}) { name } }".into())
    );
}

#[test]
fn select_with_limit_offset() {
    let stmt = sql_to_graphql("SELECT name FROM User LIMIT 10 OFFSET 5").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { User(limit: 10, offset: 5) { name } }".into())
    );
}

#[test]
fn select_with_string_where() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE name = 'Alice'").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { User(filter: {name: {_eq: \"Alice\"}}) { name } }".into())
    );
}

#[test]
fn select_with_and() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE age > 25 AND name = 'Alice'").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_and"));
            assert!(gql.contains("_gt: 25"));
            assert!(gql.contains("_eq: \"Alice\""));
        }
        _ => panic!("expected Query"),
    }
}

// ── INSERT tests ──

#[test]
fn insert_single_row() {
    let stmt = sql_to_graphql("INSERT INTO User (name, age) VALUES ('Alice', 30)").unwrap();
    match stmt {
        SqlStatement::Mutation {
            graphql,
            table_name,
            mutation_name,
            kind,
        } => {
            assert_eq!(kind, MutationKind::Insert);
            assert_eq!(table_name, "User");
            assert_eq!(mutation_name, "add_User");
            assert_eq!(
                graphql,
                "mutation { add_User(input: {name: \"Alice\", age: 30}) { _docID } }"
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn insert_multi_row() {
    let stmt =
        sql_to_graphql("INSERT INTO User (name, age) VALUES ('Alice', 30), ('Bob', 25)").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Insert);
            assert!(graphql.contains("[{name: \"Alice\", age: 30}, {name: \"Bob\", age: 25}]"));
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn insert_with_returning() {
    let stmt =
        sql_to_graphql("INSERT INTO User (name, age) VALUES ('Alice', 30) RETURNING _docID, name")
            .unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, .. } => {
            assert!(graphql.contains("{ _docID name }"));
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn insert_without_columns_fails() {
    let result = sql_to_graphql("INSERT INTO User VALUES ('Alice', 30)");
    assert!(result.is_err());
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_rejects_conflict_column_missing_from_insert() {
    let short = "INSERT INTO t (a, b) VALUES (1) ON CONFLICT (a, b) DO UPDATE SET a = 2";
    assert!(matches!(
        sql_to_graphql(short),
        Err(PgCompatError::UnsupportedSql(msg)) if msg == "ON CONFLICT column `b` has no INSERT value"
    ));
    for sql in [
        "INSERT INTO t (a) VALUES (1) ON CONFLICT (b) DO UPDATE SET a = 2",
        "INSERT INTO t (a) VALUES (1) ON CONFLICT (a, b) DO UPDATE SET a = 2",
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::UnsupportedSql(msg)) => assert_eq!(
                msg,
                "ON CONFLICT column `b` is not in the INSERT column list"
            ),
            other => panic!("expected UnsupportedSql, got {other:?}"),
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_do_update_requires_column_target() {
    for sql in [
        "INSERT INTO t (a) VALUES (1) ON CONFLICT DO UPDATE SET a = 2",
        "INSERT INTO t (a) VALUES (1) ON CONFLICT ON CONSTRAINT k DO UPDATE SET a = 2",
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::UnsupportedSql(msg)) => assert_eq!(
                msg,
                "ON CONFLICT DO UPDATE requires a column conflict target"
            ),
            other => panic!("expected UnsupportedSql, got {other:?}"),
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_filters_check_and_update_by_every_conflict_column() {
    let mut types = FieldTypeMap::new();
    types.insert("b".to_string(), ScalarKind::NillableString);
    let stmt = sql_to_graphql_typed(
        "INSERT INTO t (a, b) VALUES (11, 22) ON CONFLICT (b, a) DO UPDATE SET c = 33",
        Some(&types),
    )
    .unwrap();
    match stmt {
        SqlStatement::Upsert { graphql, .. } => {
            assert_eq!(
                graphql,
                "mutation { row_0: upsert_t(filter: {b: {_eq: \"22\"}, a: {_eq: 11}}, add: {a: 11, b: \"22\"}, update: {c: 33}) { _docID } }"
            );
        }
        _ => panic!("expected Upsert"),
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values")]
fn upsert_puts_every_values_row_in_one_mutation() {
    let stmt = sql_to_graphql(
        "INSERT INTO Stores (city, label) VALUES ('Hull', 'ignored'), ('Bath', 'third') \
         ON CONFLICT (city) DO UPDATE SET label = 'changed'",
    )
    .unwrap();
    let SqlStatement::Upsert { graphql, rows, .. } = stmt else {
        panic!("expected Upsert");
    };
    assert_eq!(rows, 2);
    assert_eq!(
        graphql,
        "mutation { row_0: upsert_Stores(filter: {city: {_eq: \"Hull\"}}, add: {city: \"Hull\", label: \"ignored\"}, update: {label: \"changed\"}) { _docID } row_1: upsert_Stores(filter: {city: {_eq: \"Bath\"}}, add: {city: \"Bath\", label: \"third\"}, update: {label: \"changed\"}) { _docID } }"
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_do_nothing_without_target_stays_on_insert_path() {
    let stmt = sql_to_graphql("INSERT INTO t (a) VALUES (1) ON CONFLICT DO NOTHING").unwrap();
    assert!(matches!(
        stmt,
        SqlStatement::Mutation {
            kind: MutationKind::Insert,
            ..
        }
    ));
}

// ── UPDATE tests ──

#[test]
fn update_with_where() {
    let stmt =
        sql_to_graphql("UPDATE User SET age = 31, name = 'Bob' WHERE name = 'Alice'").unwrap();
    match stmt {
        SqlStatement::Mutation {
            graphql,
            table_name,
            mutation_name,
            kind,
        } => {
            assert_eq!(kind, MutationKind::Update);
            assert_eq!(table_name, "User");
            assert_eq!(mutation_name, "update_User");
            assert_eq!(
                graphql,
                "mutation { update_User(filter: {name: {_eq: \"Alice\"}}, input: {age: 31, name: \"Bob\"}) { _docID } }"
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn update_with_docid() {
    let stmt = sql_to_graphql("UPDATE User SET age = 31 WHERE _docID = 'bae-abc123'").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Update);
            assert!(graphql.contains("docID: \"bae-abc123\""));
            assert!(graphql.contains("input: {age: 31}"));
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn update_without_where() {
    let stmt = sql_to_graphql("UPDATE User SET age = 0").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Update);
            assert_eq!(
                graphql,
                "mutation { update_User(input: {age: 0}) { _docID } }"
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn update_arithmetic_rejected() {
    let result = sql_to_graphql("UPDATE User SET age = age + 1 WHERE name = 'Alice'");
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(err.contains("arithmetic"));
}

// ── DELETE tests ──

#[test]
fn delete_with_where() {
    let stmt = sql_to_graphql("DELETE FROM User WHERE name = 'Alice'").unwrap();
    match stmt {
        SqlStatement::Mutation {
            graphql,
            table_name,
            mutation_name,
            kind,
        } => {
            let MutationKind::Delete { selector, .. } = kind else {
                panic!("expected DELETE");
            };
            assert_eq!(table_name, "User");
            assert_eq!(mutation_name, "delete_User");
            assert!(graphql.contains("delete_User(filter: $filter)"));
            assert_eq!(
                selector.variables(),
                Some(serde_json::json!({"filter": {"name": {"_eq": "Alice"}}}))
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn delete_integer_filters_never_round_to_float() {
    for (literal, expected) in [
        ("-9223372036854775808", serde_json::json!(i64::MIN)),
        ("18446744073709551615", serde_json::json!(u64::MAX)),
        ("-0", serde_json::json!(0)),
        ("-1.5", serde_json::json!(-1.5)),
        ("1e3", serde_json::json!(1000.0)),
    ] {
        let SqlStatement::Mutation {
            kind: MutationKind::Delete { selector, .. },
            ..
        } = sql_to_graphql(&format!("DELETE FROM Items WHERE n = {literal}")).unwrap()
        else {
            panic!("expected a delete");
        };
        assert_eq!(
            selector.variables().unwrap()["filter"]["n"]["_eq"],
            expected
        );
    }
}

#[test]
fn delete_with_docid() {
    let stmt = sql_to_graphql("DELETE FROM User WHERE _docID = 'bae-abc123'").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            let MutationKind::Delete { selector, .. } = kind else {
                panic!("expected DELETE");
            };
            assert!(graphql.contains("docID: $ids"));
            assert_eq!(
                selector.variables(),
                Some(serde_json::json!({"ids": ["bae-abc123"]}))
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn delete_without_where() {
    let stmt = sql_to_graphql("DELETE FROM User").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert!(matches!(kind, MutationKind::Delete { .. }));
            assert_eq!(graphql, "mutation { delete_User { _docID } }");
        }
        _ => panic!("expected Mutation"),
    }
}

// ── Transaction tests ──

#[test]
fn begin_commit_discard() {
    assert_eq!(sql_to_graphql("BEGIN").unwrap(), SqlStatement::Begin);
    assert_eq!(
        sql_to_graphql("START TRANSACTION").unwrap(),
        SqlStatement::Begin
    );
    assert_eq!(sql_to_graphql("COMMIT").unwrap(), SqlStatement::Commit);
    assert_eq!(sql_to_graphql("ROLLBACK").unwrap(), SqlStatement::Rollback);
}

#[test]
fn abort_rolls_back_and_lookalikes_are_not_transaction_control() {
    for sql in ["ABORT", " abort ", "ABORT;", "/* comment */ ABORT ;"] {
        assert!(is_transaction_control(sql), "{sql}");
        assert_eq!(
            sql_to_graphql(sql).unwrap(),
            SqlStatement::Rollback,
            "{sql}"
        );
    }

    for sql in [
        r#""ABORT""#,
        "'ABORT'",
        "ABORTED",
        "SELECT 'ABORT'",
        r#"SELECT "ABORT" FROM User"#,
        "SELECT 1; ABORT",
    ] {
        assert!(!is_transaction_control(sql), "{sql}");
    }
}

// ── Parameter substitution tests ──

#[test]
fn substitute_string_param() {
    let sql = "SELECT * FROM users WHERE name = $1";
    let result = substitute_params(sql, &[Some("Alice".into())]);
    assert_eq!(result, "SELECT * FROM users WHERE name = 'Alice'");
}

#[test]
fn substitute_numeric_param() {
    let sql = "SELECT * FROM users WHERE age > $1";
    let result = substitute_params(sql, &[Some("25".into())]);
    assert_eq!(result, "SELECT * FROM users WHERE age > 25");
}

#[test]
fn substitute_null_param() {
    let sql = "INSERT INTO users (name) VALUES ($1)";
    let result = substitute_params(sql, &[None]);
    assert_eq!(result, "INSERT INTO users (name) VALUES (NULL)");
}

#[test]
fn substitute_multiple_params() {
    let sql = "INSERT INTO users (name, age) VALUES ($1, $2)";
    let result = substitute_params(sql, &[Some("Bob".into()), Some("30".into())]);
    assert_eq!(result, "INSERT INTO users (name, age) VALUES ('Bob', 30)");
}

#[test]
fn substitute_escapes_quotes() {
    let sql = "SELECT * FROM users WHERE name = $1";
    let result = substitute_params(sql, &[Some("O'Brien".into())]);
    assert_eq!(result, "SELECT * FROM users WHERE name = 'O''Brien'");
}

#[test]
fn substitute_no_params() {
    let sql = "SELECT * FROM users";
    let result = substitute_params(sql, &[]);
    assert_eq!(result, "SELECT * FROM users");
}

#[test]
fn substitute_boolean_param() {
    let sql = "SELECT * FROM users WHERE active = $1";
    let result = substitute_params(sql, &[Some("true".into())]);
    assert_eq!(result, "SELECT * FROM users WHERE active = true");
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn substitute_only_scanned_parameters() {
    let sql = r#"SELECT '$1', "$1", x$1, $tag$ $1 $tag$, E'it\'s $1', $1, doc?$000001
        /* outer /* $1 */ $1 */ -- $1
        FROM t WHERE name = $1"#;
    assert_eq!(count_params(sql).unwrap(), 1);
    assert_eq!(
        substitute_params(sql, &[Some("O'Brien $1".into())]),
        r#"SELECT '$1', "$1", x$1, $tag$ $1 $tag$, E'it\'s $1', 'O''Brien $1', doc?'O''Brien $1'
        /* outer /* $1 */ $1 */ -- $1
        FROM t WHERE name = 'O''Brien $1'"#
    );
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn count_params_basic() {
    let count = |sql: &str| count_params(sql).unwrap();
    assert_eq!(count("SELECT * FROM users WHERE name = $1 AND age > $2"), 2);
    assert_eq!(count("SELECT * FROM users"), 0);
    assert_eq!(count("INSERT INTO t (a, b, c) VALUES ($1, $2, $3)"), 3);
}

#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn count_params_checks_wire_range() {
    assert_eq!(count_params("SELECT $65535").unwrap(), 65535);
    assert_eq!(count_params("SELECT $00000065535").unwrap(), 65535);

    let refused = |sql: &str| {
        matches!(
            count_params(sql),
            Err(PgCompatError::InvalidParameterNumber)
        )
    };
    assert!(refused("SELECT $0"));
    assert!(refused("SELECT $000000"));
    assert!(refused("SELECT $000000100000"));
    assert!(refused("SELECT $65536"));
    assert!(refused("SELECT $99999999999999999999999999"));

    let unread = "SELECT '$65536', \"$65536\", $tag$$65536$tag$ -- $65536";
    assert_eq!(count_params(unread).unwrap(), 0);

    // A placeholder directly after an operator still counts.
    assert_eq!(count_params("SELECT doc?$1 FROM t").unwrap(), 1);
    // A repeated placeholder names one slot.
    assert_eq!(count_params("SELECT $1, $1").unwrap(), 1);
    // A placeholder after a block comment is not part of it.
    assert_eq!(count_params("SELECT /* $7 */ $2").unwrap(), 2);
}

/// The scan sees the parameters the text really names: quoted bodies of every
/// flavour hide theirs, an identifier may hold a `$`, and a value is a value
/// however it is spelled.
#[test]
#[mantra_macros::req_test("defra.pgwire.prepared.arity")]
fn count_params_follows_the_lexer() {
    let count = |sql: &str| count_params(sql).unwrap();
    assert_eq!(count("SELECT $q$text $2 here$q$, $1"), 1);
    assert_eq!(count("SELECT /* outer /* inner */ $2 */ $1"), 1);
    assert_eq!(count("SELECT E'it\\'s $2', $1"), 1);
    for prefix in [
        // A backslash escapes a quote only in an escape string.
        r"SELECT '$2 C:\'",
        r"SELECT e'it\'s $2'",
        // A dollar sign continues an identifier, so $$ does not start a body.
        "SELECT 1 AS x$$2",
    ] {
        let sql = format!("{prefix}, $1");
        assert_eq!(count(&sql), 1, "{sql}");
        assert_eq!(
            substitute_params(&sql, &[Some("7".into()), Some("8".into())]),
            format!("{prefix}, 7")
        );
    }
    assert_eq!(count("SELECT 1 AS x$2"), 0);
    assert_eq!(count("SELECT $000001"), 1);
    // A bare carriage return ends a line comment.
    assert_eq!(count("SELECT 1 -- $7\r, $2"), 2);
    // Non-ASCII marks are identifier bytes even when not letters or digits.
    assert_eq!(count("SELECT 1 AS x\u{301}$2"), 0);
    let marked = "SELECT $x\u{301}$ $2 $x\u{301}$, $1 AS x\u{301}$2";
    assert_eq!(count(marked), 1);
    assert_eq!(
        substitute_params(marked, &[Some("7".into()), Some("8".into())]),
        "SELECT $x\u{301}$ $2 $x\u{301}$, 7 AS x\u{301}$2"
    );
    assert_eq!(count("SELECT 1 AS é$2"), 0);
    assert_eq!(count("SELECT $é$ $2 $é$, $1"), 1);
    // A four-byte letter is one character, in a tag or an identifier.
    assert_eq!(count("SELECT $𐐀$ $2 $𐐀$, $1"), 1);
    let adjacent = "SELECT $$a$$$$b $1$$";
    assert_eq!(count(adjacent), 0);
    assert_eq!(substitute_params(adjacent, &[Some("X".into())]), adjacent);
    assert_eq!(count("SELECT $$a$$$1"), 1);
    assert_eq!(
        substitute_params("SELECT $$a$$$1", &[Some("X".into())]),
        "SELECT $$a$$'X'"
    );
    // An unterminated tag candidate is not a body, and the scan ends.
    assert_eq!(count("SELECT $abc"), 0);
}

#[test]
fn extract_table_from_select() {
    assert_eq!(
        extract_table_from_sql("SELECT name FROM users WHERE id = 1"),
        Some("users".into())
    );
}

#[test]
fn extract_table_from_insert() {
    assert_eq!(
        extract_table_from_sql("INSERT INTO users (name) VALUES ('a')"),
        Some("users".into())
    );
}

#[test]
fn extract_table_from_begin() {
    assert_eq!(extract_table_from_sql("BEGIN"), None);
}

// ── ILIKE / BETWEEN / NOT tests ──

#[test]
fn ilike_basic() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE name ILIKE '%alice%'").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_ilike: \"%alice%\""), "got: {}", gql);
        }
        _ => panic!("expected Query"),
    }
}

#[test]
fn not_ilike() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE name NOT ILIKE '%bob%'").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_nilike: \"%bob%\""), "got: {}", gql);
        }
        _ => panic!("expected Query"),
    }
}

#[test]
fn between_basic() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE age BETWEEN 10 AND 30").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_and:"), "got: {}", gql);
            assert!(gql.contains("_ge: 10"), "got: {}", gql);
            assert!(gql.contains("_le: 30"), "got: {}", gql);
        }
        _ => panic!("expected Query"),
    }
}

#[test]
fn not_between() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE age NOT BETWEEN 10 AND 30").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_or:"), "got: {}", gql);
            assert!(gql.contains("_lt: 10"), "got: {}", gql);
            assert!(gql.contains("_gt: 30"), "got: {}", gql);
        }
        _ => panic!("expected Query"),
    }
}

#[test]
fn not_condition() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE NOT (age > 25)").unwrap();
    match stmt {
        SqlStatement::Query(gql) => {
            assert!(gql.contains("_not:"), "got: {}", gql);
            assert!(gql.contains("_gt: 25"), "got: {}", gql);
        }
        _ => panic!("expected Query"),
    }
}

#[test]
fn count_distinct_detection() {
    let stmt = sql_to_graphql("SELECT COUNT(DISTINCT status) AS cnt FROM todo").unwrap();
    match stmt {
        SqlStatement::Aggregate { aggregates, .. } => {
            assert_eq!(aggregates.len(), 1);
            assert!(aggregates[0].distinct, "expected distinct=true");
            assert_eq!(aggregates[0].field, Some("status".to_string()));
            assert_eq!(aggregates[0].alias, "cnt");
        }
        _ => panic!("expected Aggregate, got: {:?}", stmt),
    }
}

// ── Schema-aware type coercion tests ──

#[test]
fn insert_coerces_number_to_string_for_string_field() {
    let mut types = FieldTypeMap::new();
    types.insert("version".to_string(), ScalarKind::NillableString);
    types.insert("count".to_string(), ScalarKind::NillableInt);

    let stmt = sql_to_graphql_typed(
        "INSERT INTO session (version, count) VALUES (2, 42)",
        Some(&types),
    )
    .unwrap();

    match stmt {
        SqlStatement::Mutation { graphql, .. } => {
            assert!(
                graphql.contains("version: \"2\""),
                "expected version: \"2\", got: {}",
                graphql
            );
            assert!(
                graphql.contains("count: 42"),
                "expected count: 42, got: {}",
                graphql
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn insert_without_types_preserves_numbers() {
    let stmt = sql_to_graphql_typed("INSERT INTO session (version) VALUES (2)", None).unwrap();

    match stmt {
        SqlStatement::Mutation { graphql, .. } => {
            assert!(
                graphql.contains("version: 2"),
                "expected bare version: 2, got: {}",
                graphql
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn update_coerces_number_to_string_for_string_field() {
    let mut types = FieldTypeMap::new();
    types.insert("version".to_string(), ScalarKind::NillableString);

    let stmt = sql_to_graphql_typed(
        "UPDATE session SET version = 3 WHERE id = 'abc'",
        Some(&types),
    )
    .unwrap();

    match stmt {
        SqlStatement::Mutation { graphql, .. } => {
            assert!(
                graphql.contains("version: \"3\""),
                "expected version: \"3\", got: {}",
                graphql
            );
        }
        _ => panic!("expected Mutation"),
    }
}

/// The walker only matches equal keys, so an ON with another operator must be
/// refused instead of returning rows that fail the predicate.
#[test]
fn join_refuses_a_non_equality_on_predicate() {
    for sql in [
        "SELECT * FROM A a INNER JOIN B b ON a.x <> b.y",
        "SELECT * FROM A a LEFT JOIN B b ON a.x > b.y",
        "SELECT * FROM A a INNER JOIN B b ON a.x >= b.y",
        "SELECT * FROM A a INNER JOIN B b ON a.x < b.y",
        "SELECT * FROM A a INNER JOIN B b ON a.x != b.y",
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::UnsupportedSql(msg)) => {
                assert_eq!(msg, "only simple ON conditions supported", "{sql}")
            }
            other => panic!("expected UnsupportedSql for {sql}, got {other:?}"),
        }
    }
    assert!(sql_to_graphql("SELECT * FROM A a INNER JOIN B b ON a.x = b.y").is_ok());
}

/// A quoted `"*"` is an identifier, so it names its own occurrence rather than
/// every one the bare star spans.
#[test]
fn a_quoted_star_qualifier_names_an_occurrence() {
    use super::join::{join_selection, JoinOutput};

    let selection = |sql: &str| {
        let Some(sqlparser::ast::Statement::Query(query)) = first_statement(sql) else {
            panic!("expected a query: {sql}")
        };
        let sqlparser::ast::SetExpr::Select(select) = query.body.as_ref() else {
            panic!("expected a select: {sql}")
        };
        join_selection(select).unwrap().output
    };

    assert_eq!(
        selection(
            "SELECT \"*\".name FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"
        ),
        [JoinOutput::Field {
            table: Some("*".into()),
            field: "name".into(),
            alias: "name".into()
        }]
    );
    assert_eq!(
        selection("SELECT \"*\".* FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"),
        [JoinOutput::QualifiedWildcard("*".into())]
    );
    assert_eq!(
        selection("SELECT * FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"),
        [JoinOutput::Wildcard]
    );
}
