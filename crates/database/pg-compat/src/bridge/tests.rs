use rapidhash::{HashMapExt, RapidHashSet};
use schema::ScalarKind;

use super::catalog::CellKind;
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
#[mantra_macros::req_test("defra.pg_compat.predicate_depth")]
fn predicate_depth_follows_boolean_grouping() {
    use query::DEFAULT_MAX_FILTER_DEPTH as LIMIT;

    let branch = "age > 0 aNd ".repeat(LIMIT - 1);
    let sql = format!(
        "SELECT name FROM users WHERE {branch}name = 'AND OR' \
         or {branch}\"OR\" = 1 /* AND OR */"
    );
    // Each AND chain is a separate child of the OR at the depth limit.
    assert_eq!(crate::encode::extract_select_columns(&sql), ["name"]);
    let grouped = format!("SELECT name FROM users WHERE ({branch}age = 1 OR age = 2) AND age = 3");
    let parentheses = format!("{}age = 1{}", "(".repeat(LIMIT + 1), ")".repeat(LIMIT + 1));
    for rejected in [
        format!("{sql} OR age = 3"),
        grouped,
        format!("SELECT name FROM users WHERE {parentheses}"),
    ] {
        assert!(matches!(
            parse_statement(&rejected),
            Err(PgCompatError::SqlParse(message))
                if message == format!("expression exceeds maximum nesting depth of {LIMIT}")
        ));
    }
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
#[mantra_macros::req_test("defra.pg_compat.signed_literals")]
fn unary_plus_in_numeric_predicates_preserves_the_value() {
    assert_eq!(
        sql_to_graphql("SELECT name FROM User WHERE age IN (+22, 3, + -4)").unwrap(),
        SqlStatement::Query("query { User(filter: {age: {_in: [22, 3, -4]}}) { name } }".into())
    );
    for query in [
        "SELECT name FROM User WHERE age = +22",
        "SELECT name FROM User WHERE age = +CAST(22 AS INTEGER)",
        "SELECT name FROM User WHERE age BETWEEN +22 AND +25",
        "UPDATE User SET age = 1 WHERE age = +22",
    ] {
        assert_eq!(
            sql_to_graphql(query).unwrap(),
            sql_to_graphql(&query.replace('+', "")).unwrap(),
            "{query}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.signed_literals")]
fn signs_require_numeric_literals() {
    for sql in [
        "SELECT name FROM User WHERE name = +'Alice'",
        "SELECT name FROM User WHERE active = +true",
        "SELECT name FROM User WHERE age = +NULL",
        "SELECT name FROM User WHERE age IN (1, +CAST('2' AS INTEGER))",
        "SELECT name FROM User WHERE age BETWEEN 1 AND CAST(+NULL AS INTEGER)",
        "SELECT name FROM User WHERE name = - -'Alice'",
        "INSERT INTO t (a) VALUES (+NULL) ON CONFLICT (a) DO NOTHING",
        "UPDATE t SET a = -false",
    ] {
        assert!(
            matches!(
                sql_to_graphql(sql),
                Err(PgCompatError::UnsupportedSql(msg))
                    if msg == "unary sign requires a numeric literal"
            ),
            "{sql}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.signed_literals")]
fn quoted_operands_follow_the_column_before_signs_apply() {
    let mut types = FieldTypeMap::new();
    types.insert("n".into(), ScalarKind::NillableInt);
    types.insert("f".into(), ScalarKind::NillableFloat64);
    types.insert("name".into(), ScalarKind::NillableString);
    types.insert("active".into(), ScalarKind::NillableBool);
    let translate = |sql: &str| sql_to_graphql_typed(sql, Some(&types));

    for (input, expected) in [
        ("n = '007'", "n = 7"),
        ("active = 'TRUE'", "active = true"),
        ("active = 'FaLsE'", "active = false"),
        ("n = -'42'", "n = -42"),
        ("n = - -'-9223372036854775808'", "n = -9223372036854775808"),
        ("n = - - -9223372036854775808", "n = -9223372036854775808"),
        ("n = - -9223372036854775807", "n = 9223372036854775807"),
        ("n = - -3.5", "n = 3.5"),
        ("n = - -1e3", "n = 1e3"),
        ("f = - -9223372036854775808", "f = 9223372036854775808"),
        ("n IN (+'+42', '007')", "n IN (42, 7)"),
        ("f BETWEEN -'3.50' AND '3.50'", "f BETWEEN -3.5 AND 3.5"),
    ] {
        let select = |predicate: &str| format!("SELECT name FROM t WHERE {predicate}");
        assert_eq!(
            translate(&select(input)).unwrap(),
            translate(&select(expected)).unwrap(),
            "{input}"
        );
    }
    assert_eq!(
        translate("SELECT name FROM t WHERE active = 'Alice'").unwrap(),
        SqlStatement::Query(r#"query { t(filter: {active: {_eq: "Alice"}}) { name } }"#.into())
    );
    assert_eq!(
        translate("SELECT name FROM t WHERE name = '3.50'").unwrap(),
        SqlStatement::Query(r#"query { t(filter: {name: {_eq: "3.50"}}) { name } }"#.into())
    );
    assert_eq!(
        translate("UPDATE t SET f = '3.50', n = '007'").unwrap(),
        translate("UPDATE t SET f = 3.5, n = 7").unwrap()
    );
    for (predicate, operand) in [
        ("n = - -9223372036854775808", "9223372036854775808"),
        ("n = - -'9223372036854775808'", "9223372036854775808"),
        (
            "n IN (1, - -'+9223372036854775808')",
            "+9223372036854775808",
        ),
        (
            "n BETWEEN -9223372036854775809 AND 0",
            "-9223372036854775809",
        ),
    ] {
        for statement in ["SELECT name FROM t", "UPDATE t SET n = 1"] {
            let sql = format!("{statement} WHERE {predicate}");
            let error = translate(&sql).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("unsupported SQL: invalid integer: {operand}"),
                "{sql}"
            );
        }
    }
    for (assignment, expected) in [
        ("n = 'Alice'", "invalid integer: Alice"),
        ("n = +'abc'", "invalid integer: abc"),
        ("n = '3.50'", "invalid integer: 3.50"),
        (
            "n = '9223372036854775808'",
            "invalid integer: 9223372036854775808",
        ),
        (
            "n = -'-9223372036854775808'",
            "integer overflow negating -9223372036854775808",
        ),
        ("f = 'NaN'", "invalid float: NaN"),
        ("f = '1e999'", "invalid float: 1e999"),
        ("f = 'abc'", "invalid float: abc"),
        ("name = -'42'", "unary sign requires a numeric literal"),
        ("active = +'true'", "unary sign requires a numeric literal"),
    ] {
        let error = translate(&format!("UPDATE t SET {assignment}")).unwrap_err();
        assert!(
            matches!(&error, PgCompatError::UnsupportedSql(msg) if msg == expected),
            "{assignment}: {error}"
        );
    }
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
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn ordinary_windows_interpret_the_sign_only_at_the_bound() {
    let sql = "SELECT name FROM User WHERE name = $1 LIMIT $1 OFFSET $1";
    let bound = substitute_params(sql, &[Some("+1".into())]);
    for query in [
        "SELECT name FROM User WHERE name = '+1' LIMIT +1 OFFSET +1",
        "SELECT name FROM User WHERE name = '+1' LIMIT '+1' OFFSET '+1'",
        &bound,
    ] {
        let SqlStatement::Query(gql) = sql_to_graphql(query).unwrap() else {
            panic!("expected a query");
        };
        assert!(gql.contains("name: {_eq: \"+1\"}"), "{gql}");
        assert!(gql.contains("limit: 1"), "{gql}");
        assert!(gql.contains("offset: 1"), "{gql}");
    }
    for clause in ["LIMIT", "OFFSET"] {
        for invalid in ["-1", "'-1'", "'+1x'", "1.5", "9223372036854775808"] {
            let sql = format!("SELECT name FROM User {clause} {invalid}");
            assert!(sql_to_graphql(&sql).is_err(), "{sql}");
        }
    }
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
            ..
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
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn upsert_validates_every_row_before_execution() {
    for (values, width) in [("(1)", 1), ("(1, 2), (3)", 1), ("(1, 2, 3)", 3)] {
        for action in ["DO NOTHING", "DO UPDATE SET a = 3"] {
            let sql = format!("INSERT INTO t (a, b) VALUES {values} ON CONFLICT (b) {action}");
            assert!(
                matches!(
                    sql_to_graphql(&sql),
                    Err(PgCompatError::UnsupportedSql(msg))
                        if msg == format!("VALUES row has {width} values but 2 columns specified")
                ),
                "{sql}"
            );
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_rejects_conflict_column_missing_from_insert() {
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
fn upsert_do_nothing_rejects_named_constraint() {
    let sql = "INSERT INTO t (a) VALUES (1) ON CONFLICT ON CONSTRAINT k DO NOTHING";
    match sql_to_graphql(sql) {
        Err(PgCompatError::UnsupportedSql(msg)) => assert_eq!(
            msg,
            "ON CONFLICT DO NOTHING requires a column conflict target"
        ),
        other => panic!("expected UnsupportedSql, got {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_rejects_conditional_update_instead_of_ignoring_predicate() {
    let sql = "INSERT INTO t (a) VALUES (1), (2) ON CONFLICT (a) DO UPDATE SET b = 3 WHERE false";
    match sql_to_graphql(sql) {
        Err(PgCompatError::UnsupportedSql(msg)) => {
            assert_eq!(msg, "ON CONFLICT DO UPDATE WHERE is not supported");
        }
        other => panic!("expected UnsupportedSql, got {other:?}"),
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.conflict_target")]
fn upsert_filters_check_and_update_by_every_conflict_column() {
    let mut types = FieldTypeMap::new();
    types.insert("b".to_string(), ScalarKind::NillableString);
    let signed = sql_to_graphql_typed(
        "INSERT INTO t (a, b) VALUES (+11, +22), (12, - +22) ON CONFLICT (b, a) DO NOTHING",
        Some(&types),
    )
    .unwrap();
    let SqlStatement::Upsert { rows, .. } = signed else {
        panic!("expected Upsert")
    };
    assert_eq!(
        rows[0].insert_graphql,
        r#"mutation { add_t(input: {a: 11, b: "22"}) { _docID } }"#
    );
    assert_eq!(
        rows[0].check_graphql.as_deref(),
        Some(r#"query { t(filter: {b: {_eq: "22"}, a: {_eq: 11}}) { _docID } }"#)
    );
    assert_eq!(
        rows[1].insert_graphql,
        r#"mutation { add_t(input: {a: 12, b: "-22"}) { _docID } }"#
    );
    assert_eq!(
        rows[1].check_graphql.as_deref(),
        Some(r#"query { t(filter: {b: {_eq: "-22"}, a: {_eq: 12}}) { _docID } }"#)
    );
    let stmt = sql_to_graphql_typed(
        "INSERT INTO t (a, b) VALUES (11, 22) ON CONFLICT (b, a) DO UPDATE SET c = 33",
        Some(&types),
    )
    .unwrap();
    match stmt {
        SqlStatement::Upsert { rows, .. } => {
            assert_eq!(
                rows[0].insert_graphql,
                "mutation { add_t(input: {a: 11, b: \"22\"}) { _docID } }"
            );
            assert_eq!(
                rows[0].check_graphql.as_deref(),
                Some("query { t(filter: {b: {_eq: \"22\"}, a: {_eq: 11}}) { _docID } }")
            );
            assert_eq!(
                rows[0].update_graphql.as_deref(),
                Some(
                    "mutation { update_t(filter: {b: {_eq: \"22\"}, a: {_eq: 11}}, input: {c: 33}) { _docID } }"
                )
            );
        }
        _ => panic!("expected Upsert"),
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn targetless_do_nothing_on_distinct_keys_stays_an_insert() {
    // No conflict target asserts nothing; one row must not suppress another.
    let stmt = sql_to_graphql("INSERT INTO t (a) VALUES (1), (2) ON CONFLICT DO NOTHING").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Insert);
            assert_eq!(
                graphql,
                "mutation { add_t(input: [{a: 1}, {a: 2}]) { _docID } }"
            );
        }
        other => panic!("expected an insert, got {other:?}"),
    }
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

#[test]
#[mantra_macros::req_test("defra.pg_compat.upsert.values_batch")]
fn upsert_translates_every_values_row_in_order() {
    let stmt =
        sql_to_graphql("INSERT INTO t (a) VALUES (1), (2) ON CONFLICT (a) DO UPDATE SET a = 3")
            .unwrap();
    match stmt {
        SqlStatement::Upsert {
            table_name, rows, ..
        } => {
            assert_eq!(table_name, "t");
            let checks: Vec<&str> = rows
                .iter()
                .map(|r| r.check_graphql.as_deref().unwrap())
                .collect();
            assert_eq!(
                checks,
                [
                    "query { t(filter: {a: {_eq: 1}}) { _docID } }",
                    "query { t(filter: {a: {_eq: 2}}) { _docID } }",
                ]
            );
            let inserts: Vec<&str> = rows.iter().map(|r| r.insert_graphql.as_str()).collect();
            assert_eq!(
                inserts,
                [
                    "mutation { add_t(input: {a: 1}) { _docID } }",
                    "mutation { add_t(input: {a: 2}) { _docID } }",
                ]
            );
            assert_eq!(
                rows[1].update_graphql.as_deref(),
                Some("mutation { update_t(filter: {a: {_eq: 2}}, input: {a: 3}) { _docID } }")
            );
        }
        _ => panic!("expected Upsert"),
    }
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
            ..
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
            ..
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
#[mantra_macros::req_test("defra.pg_compat.cascade.parents")]
fn delete_integer_filters_never_round_to_float() {
    for (literal, expected) in [
        ("(5)", serde_json::json!(5)),
        ("(- -50)", serde_json::json!(50)),
        ("+ -5", serde_json::json!(-5)),
        ("- +5", serde_json::json!(-5)),
        ("- -5", serde_json::json!(5)),
        ("-(-5)", serde_json::json!(5)),
        ("- - -5", serde_json::json!(-5)),
        ("- -18446744073709551615", serde_json::json!(u64::MAX)),
        ("- - -9223372036854775808", serde_json::json!(i64::MIN)),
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
#[mantra_macros::req_test("defra.pg_compat.transaction.abort")]
fn abort_rolls_back_and_lookalikes_are_not_transaction_control() {
    for sql in [
        "ABORT",
        " abort ",
        "ABORT;",
        "/* comment */ ABORT ;",
        "-- comment\nABORT",
        "ABORT WORK",
        "ABORT TRANSACTION",
        "ABORT AND CHAIN",
        "ABORT AND NO CHAIN",
        "ABORT WORK AND NO CHAIN;",
        "ABORT TRANSACTION AND CHAIN;",
    ] {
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
        "ABORTED",
        "ABORT;;",
        "ABORT WORK TRANSACTION",
        "ABORT NO CHAIN",
        "ABORT AND",
    ] {
        assert!(!is_transaction_control(sql), "{sql}");
        assert!(
            !matches!(sql_to_graphql(sql), Ok(SqlStatement::Rollback)),
            "{sql}"
        );
    }

    for sql in ["BEGINX", "COMMITTED", "ROLLBACKED", "START TRANSACTIONX"] {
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
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn a_boolean_filter_translates_to_a_boolean() {
    let types: FieldTypeMap = [
        ("active".to_string(), ScalarKind::Bool),
        ("name".to_string(), ScalarKind::String),
    ]
    .into_iter()
    .collect();
    // Bind as the handler does, then translate: the substitution quotes a
    // Boolean's text, and the column's type decides that it is a Boolean.
    let bound = crate::bridge::substitute_params(
        "SELECT * FROM users WHERE active = $1",
        &[Some("true".into())],
    );
    let translated =
        crate::bridge::sql_to_graphql_typed(&bound, Some(&types)).expect("the filter translates");
    let SqlStatement::Query(translated) = translated else {
        panic!("a SELECT is a query");
    };
    assert!(
        translated.contains("active: {_eq: true}"),
        "a Boolean column binds a Boolean: {translated}"
    );
    let bound = crate::bridge::substitute_params(
        "SELECT * FROM users WHERE name = $1",
        &[Some("x".into())],
    );
    let translated =
        crate::bridge::sql_to_graphql_typed(&bound, Some(&types)).expect("the filter translates");
    let SqlStatement::Query(translated) = translated else {
        panic!("a SELECT is a query");
    };
    assert!(
        translated.contains("name: {_eq: \"x\"}"),
        "a text column still binds text: {translated}"
    );
}

#[test]
fn substitute_boolean_param() {
    let sql = "SELECT * FROM users WHERE active = $1";
    let result = substitute_params(sql, &[Some("true".into())]);
    // The schema of each input (including joins, set arms and conflict
    // columns) chooses the GraphQL type, not a query-wide parameter flag.
    assert_eq!(result, "SELECT * FROM users WHERE active = 'true'");
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn parameter_escape_prefix_respects_identifiers() {
    for prefix in ["col$e", "cléE"] {
        let raw = format!(r"SELECT {prefix}'\', $1, E'it\'s $2'");
        assert_eq!(count_params(&raw).unwrap(), 1);
        assert_eq!(
            substitute_params(&raw, &[Some("bound".into())]),
            format!(r"SELECT {prefix}'\', 'bound', E'it\'s $2'")
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn prepared_conflict_values_follow_the_column() {
    let types = [
        ("active".to_string(), ScalarKind::Bool),
        ("label".to_string(), ScalarKind::String),
        ("phone".to_string(), ScalarKind::String),
    ]
    .into_iter()
    .collect();
    let sql = substitute_params(
        "INSERT INTO users (active, label, phone) VALUES ($1, $1, $2) \
         ON CONFLICT (active, label) DO UPDATE SET phone = $2",
        &[Some("true".into()), Some("+15551234567".into())],
    );
    let SqlStatement::Upsert { rows, .. } = sql_to_graphql_typed(&sql, Some(&types)).unwrap()
    else {
        panic!("expected an upsert")
    };
    let row = &rows[0];
    assert!(row
        .insert_graphql
        .contains(r#"active: true, label: "true", phone: "+15551234567""#));
    for graphql in [row.check_graphql.as_deref(), row.update_graphql.as_deref()] {
        let graphql = graphql.expect("a conflict target is checked and updated");
        assert!(
            graphql.contains(r#"active: {_eq: true}, label: {_eq: "true"}"#),
            "{graphql}"
        );
    }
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
        statement_table(
            &parse_statement("SELECT name FROM users WHERE id = 1")
                .unwrap()
                .unwrap()
        ),
        Some("users".into())
    );
}

#[test]
fn extract_table_from_insert() {
    assert_eq!(
        statement_table(
            &parse_statement("INSERT INTO users (name) VALUES ('a')")
                .unwrap()
                .unwrap()
        ),
        Some("users".into())
    );
}

#[test]
fn extract_table_from_begin() {
    assert_eq!(
        statement_table(&parse_statement("BEGIN").unwrap().unwrap()),
        None
    );
}

// ── ILIKE / BETWEEN / NOT tests ──

#[test]
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn numeric_text_patterns_stay_quoted() {
    let types = [("name".into(), ScalarKind::String)].into_iter().collect();
    for (operator, filter) in [
        ("LIKE", "_like"),
        ("NOT LIKE", "_nlike"),
        ("ILIKE", "_ilike"),
        ("NOT ILIKE", "_nilike"),
    ] {
        let template = format!("SELECT name FROM users WHERE name {operator} $1");
        let bare = format!("SELECT name FROM users WHERE name {operator} 1_0");
        assert!(
            matches!(
                sql_to_graphql(&bare),
                Err(PgCompatError::UnsupportedSql(reason))
                    if reason == "single-character wildcard on LIKE or ILIKE"
            ),
            "accepted {bare} or refused it for the wrong reason"
        );
        for value in [r"a\b", "a_b"] {
            let bound = substitute_params(&template, &[Some(value.into())]);
            for map in [Some(&types), None] {
                assert!(
                    matches!(
                        sql_to_graphql_typed(&bound, map),
                        Err(PgCompatError::UnsupportedSql(_))
                    ),
                    "accepted {bound}"
                );
            }
        }
        let sql = substitute_params(&template, &[Some("123".into())]);
        for map in [Some(&types), None] {
            let SqlStatement::Query(query) = sql_to_graphql_typed(&sql, map).unwrap() else {
                panic!("expected Query");
            };
            assert!(query.contains(&format!("{filter}: \"123\"")), "{query}");
        }
    }
}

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
            assert!(gql.contains("_le: 25"), "got: {}", gql);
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
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn insert_coerces_number_to_string_for_string_field() {
    let mut types = FieldTypeMap::new();
    types.insert("version".to_string(), ScalarKind::NillableString);
    types.insert("count".to_string(), ScalarKind::NillableInt);

    let stmt = sql_to_graphql_typed(
        "INSERT INTO session (version, count) VALUES (2, 42), (+3, +43), ('+4', 44)",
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
            assert!(graphql.contains("version: \"3\""), "{graphql}");
            assert!(graphql.contains("version: \"+4\""), "{graphql}");
            assert!(graphql.contains("count: 43"), "{graphql}");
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

#[test]
#[mantra_macros::req_test("defra.pg_compat.joins")]
fn join_offsets_only_consume_bounded_pages() {
    let join = "SELECT a.label FROM Labels a JOIN Flags b ON a.bucket = b.bucket";
    for (sql, skip, take) in [
        (format!("{join} OFFSET 2"), 2, usize::MAX),
        (format!("({join} OFFSET 2) OFFSET 3"), 5, usize::MAX),
        (format!("({join} OFFSET 2) LIMIT 4 OFFSET 3"), 5, 4),
        (format!("({join} LIMIT 4 OFFSET 2) LIMIT 3 OFFSET 3"), 5, 1),
        (format!("({join} LIMIT 4 OFFSET 2) OFFSET 5"), 6, 0),
    ] {
        let SqlStatement::Join(plan) = sql_to_graphql(&sql).unwrap() else {
            panic!("expected join: {sql}")
        };
        assert_eq!(plan.offset, skip, "{sql}");
        assert_eq!(plan.limit, take, "{sql}");
    }
}

/// A quoted `"*"` is an identifier, so it names its own occurrence rather than
/// every one the bare star spans.
#[test]
fn a_quoted_star_qualifier_names_an_occurrence() {
    use super::join::{JoinColumn, JoinItem, JoinTable};

    let selection = |sql: &str| {
        let SqlStatement::Join(plan) = sql_to_graphql(sql).unwrap() else {
            panic!("expected a join: {sql}")
        };
        assert_eq!(plan.qualifiers, ["*", "s"]);
        plan.projection
    };

    assert_eq!(
        selection(
            "SELECT \"*\".name FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"
        ),
        [JoinItem::Column {
            source: JoinColumn {
                table: Some(JoinTable::Qualifier(0)),
                field: "name".into(),
            },
            alias: "name".into()
        }]
    );
    assert_eq!(
        selection("SELECT \"*\".* FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"),
        [JoinItem::Wildcard(Some(0))]
    );
    assert_eq!(
        selection("SELECT * FROM People AS \"*\" LEFT JOIN Passes s ON \"*\".code = s.code"),
        [JoinItem::Wildcard(None)]
    );
}

// ── System catalog routing ──

#[test]
fn catalog_routing_follows_the_parsed_statement_not_its_text() {
    // The token as data: an ordinary mutation that mentions it must run.
    assert!(!is_system_catalog_query(
        "DELETE FROM users WHERE source = 'pg_catalog'"
    ));
    assert!(!is_system_catalog_query(
        "UPDATE users SET bio = 'information_schema' WHERE id = 1"
    ));
    assert!(!is_system_catalog_query(
        "INSERT INTO audit (origin) VALUES ('current_schema')"
    ));
    assert!(!is_system_catalog_query(
        "CREATE TABLE audit (origin TEXT DEFAULT 'pg_catalog')"
    ));
    // A user table whose name merely starts `pg_`, unqualified.
    assert!(!is_system_catalog_query("SELECT * FROM pg_events"));
    assert!(!is_system_catalog_query(
        "SELECT * FROM users WHERE tz = 'current_schema'"
    ));
    // A mutation whose target carries a column of the same name.
    assert!(!is_system_catalog_query(
        "UPDATE pg_events SET origin = 'pg_catalog'"
    ));

    // Real catalog queries, and only those.
    assert!(is_system_catalog_query(
        "SELECT typname FROM pg_catalog.pg_type"
    ));
    assert!(is_system_catalog_query(
        "SELECT table_name FROM information_schema.tables"
    ));
    assert!(is_system_catalog_query("SELECT current_schema()"));
    // A client may wrap the call, and the wrapper adds nothing.
    assert_eq!(
        catalog_query("SELECT (current_schema())"),
        Some(CatalogQuery::CurrentSchema)
    );
    assert_eq!(
        catalog_query("SELECT ((current_schema())) AS schema"),
        Some(CatalogQuery::CurrentSchema)
    );
    assert_eq!(
        catalog_query("(SELECT current_schema())"),
        Some(CatalogQuery::CurrentSchema),
        "a parenthesized statement body is still the call"
    );
    // A catalog statement whose shape this surface does not execute is
    // refused by the catalog handler, not planned and not ordinary SQL: it is
    // the catalog's, and its classification says unsupported.
    assert!(is_system_catalog_query(
        "SELECT a.attname FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i ON a.attrelid = i.indrelid"
    ));
    assert!(matches!(
        crate::bridge::catalog_classification(
            "SELECT a.attname FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i ON a.attrelid = i.indrelid"
        ),
        crate::bridge::CatalogStatement::Unsupported
    ));
}

/// A clause that narrows or orders the row set makes the statement the user's:
/// the synthetic answer is one row and would ignore it.
#[test]
fn current_schema_with_limit_zero_is_not_catalog() {
    use crate::bridge::{catalog_query, CatalogQuery};

    assert_eq!(
        catalog_query("SELECT current_schema() LIMIT 0"),
        Some(CatalogQuery::CurrentSchema),
        "the scalar's window is the plan's: zero rows with its own schema"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() OFFSET 1"),
        Some(CatalogQuery::CurrentSchema),
        "an offset past the only row is an empty answer with its schema"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() ORDER BY 1"),
        None,
        "the answer is computed, not ordered"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() WHERE false"),
        None,
        "a predicate is the user's query"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() HAVING false"),
        None,
        "a having clause is the user's query"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() GROUP BY 1"),
        None,
        "a grouping is the user's query"
    );
    assert_eq!(
        catalog_query("SELECT DISTINCT ON (1 / 0) current_schema()"),
        None,
        "a distinct key is evaluated, and this one faults"
    );
    assert_eq!(
        catalog_query("(SELECT current_schema() LIMIT 0)"),
        None,
        "an inner clause narrows too"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() INTO TEMP snapshot"),
        None,
        "an INTO asks for a table, not a row"
    );
    assert_eq!(
        catalog_query("SELECT table_name INTO TEMP snapshot FROM information_schema.tables"),
        None,
        "a catalog read that writes into a table is still a creation"
    );
    assert_eq!(
        catalog_query(
            "WITH c AS (SELECT 1 INTO pg_catalog.snapshot) \
             SELECT table_name FROM information_schema.tables"
        ),
        None,
        "a CTE that writes into a table is refused by the server, not answered"
    );
    assert_eq!(
        catalog_query(
            "SELECT table_name FROM information_schema.tables \
             WHERE EXISTS (SELECT 1 INTO pg_catalog.snapshot)"
        ),
        None,
        "a subquery that writes into a table is refused by the server, not answered"
    );
    assert_eq!(
        catalog_query("WITH c AS (SELECT 1) UPDATE pg_catalog.pg_type SET typname = typname"),
        None,
        "a statement carried as a query is not a read"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type FOR UPDATE"),
        None,
        "the synthetic answer takes no lock"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type"),
        Some(CatalogQuery::PgTypes)
    );
    // `LIMIT 0` is a plan whose window selects no rows, not a refused one: the
    // plan is what keeps the answer honest.
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type LIMIT 0"),
        Some(CatalogQuery::PgTypes)
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type ORDER BY oid"),
        Some(CatalogQuery::PgTypes),
        "an ordering the plan applies is a plan"
    );
    assert_eq!(
        catalog_query(
            "SELECT oid, typname FROM (SELECT oid, typname FROM pg_catalog.pg_type LIMIT 0) AS t"
        ),
        None,
        "a derived table's own LIMIT narrows the rows"
    );
    assert_eq!(
        catalog_query("SELECT current_schema()"),
        Some(CatalogQuery::CurrentSchema)
    );
}

/// The kind is decided by the statement, not its text: a comment naming
/// `current_schema` cannot turn a `pg_type` query into a `current_schema` row.
#[test]
fn a_catalog_comment_does_not_change_the_answer() {
    use crate::bridge::{catalog_query, CatalogQuery};

    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type /* current_schema */"),
        Some(CatalogQuery::PgTypes)
    );
    assert_eq!(
        catalog_query("SELECT current_schema() AS information_schema"),
        Some(CatalogQuery::CurrentSchema)
    );
    assert_eq!(
        catalog_query("SELECT table_name FROM information_schema.tables"),
        Some(CatalogQuery::InfoSchemaTables)
    );
    assert_eq!(
        catalog_query(
            "SELECT tablename FROM pg_catalog.pg_indexes /* information_schema.columns */"
        ),
        Some(CatalogQuery::PgIndexes)
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i ON a.attrelid = i.indrelid"
        ),
        None,
        "the key-membership conjunct is part of the shape"
    );
}

/// Describe and Execute answer the same columns: the description is chosen
/// from the same parsed kind, so a comment cannot change it.
#[test]
fn a_catalog_comment_does_not_change_the_described_columns() {
    let described: Vec<String> = crate::encode::describe_system_catalog(
        "SELECT oid, typname FROM pg_catalog.pg_type /* current_schema */",
    )
    .into_iter()
    .map(|field| field.name().to_string())
    .collect();
    assert_eq!(described, ["oid", "typname"]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn catalog_classification_resolves_known_relations() {
    use crate::bridge::{catalog_query, CatalogQuery};

    for (short, qualified) in [
        ("PG_INDEXES", "pg_catalog.pg_indexes"),
        ("\"pg_type\"", "pg_catalog.pg_type"),
    ] {
        let short = catalog_classification(&format!("SELECT * FROM {short}"));
        assert!(matches!(short, CatalogStatement::Planned(_)));
        assert_eq!(
            short,
            catalog_classification(&format!("SELECT * FROM {qualified}"))
        );
    }

    assert_eq!(
        catalog_query("SELECT (typname) table FROM pg_type"),
        Some(CatalogQuery::PgTypes),
        "an expression alias after ')' does not start a TABLE body"
    );
    for sql in [
        "SELECT * FROM tables",
        "SELECT * FROM columns",
        "DROP TABLE public.users",
        r#"TABLE "PG_CATALOG".users"#,
        r#"TABLE "PG_TYPE""#,
        r#"SELECT 1 WHERE EXISTS (TABLE "PG_CATALOG".users)"#,
        "SELECT 1 WHERE EXISTS (WITH c AS (SELECT 1) TABLE public.users)",
        r#"SELECT 1 WHERE EXISTS (WITH c AS (SELECT 1) TABLE "PG_TYPE")"#,
        r#"SELECT 'TABLE PG_CATALOG.users' WHERE EXISTS (TABLE "PG_CATALOG".users)"#,
        "CREATE TABLE columns (id TEXT)",
        "INSERT INTO tables (id) VALUES ('item')",
        "UPDATE tables SET id = 'updated'",
        "DELETE FROM tables WHERE id = 'item'",
        "ALTER TABLE tables ADD COLUMN x TEXT",
        "CREATE INDEX i ON tables (id)",
        "SELECT * FROM pg_catalog",
        "SELECT * FROM pg_events",
        "SELECT * FROM public.pg_indexes",
        "SELECT * FROM \"PG_TYPE\"",
        "SELECT * FROM \"pg_catalog.pg_type\"",
        r#"SELECT "current_schema" FROM users"#,
        "SELECT origin AS pg_catalog FROM users WHERE origin = 'information_schema.tables'",
        "SELECT origin, COUNT(*) FROM pg_events /* pg_catalog.pg_type */ \
         WHERE active = 'true' GROUP BY origin HAVING COUNT(*) = 1",
    ] {
        assert_eq!(
            catalog_classification(sql),
            CatalogStatement::Ordinary,
            "{sql}"
        );
    }
    for sql in [
        "DROP TABLE pg_catalog.pg_type",
        "SELECT 1 INTO pg_catalog.snapshot",
        "TABLE PG_CATALOG.users",
        "TABLE PG_TYPE",
        "SELECT 1 WHERE EXISTS (TABLE PG_CATALOG.users)",
        "SELECT 1 WHERE EXISTS (WITH c AS (SELECT 1) TABLE pg_type)",
        "SELECT 1 WHERE EXISTS (WITH c AS (SELECT 1), d AS MATERIALIZED (SELECT (1)) /* body */ TABLE PG_TYPE)",
        "SELECT * FROM pg_catalog.pg_type JOIN users ON users.id = pg_type.oid",
        "SELECT * FROM pg_catalog.pg_enum",
        "SELECT * FROM pg_catalog.pg_type JOIN pg_catalog.pg_enum ON 1 = 1",
        "SELECT * FROM pg_catalog.pg_attribute",
        "SELECT * FROM information_schema.table_constraints",
        "SELECT * FROM information_schema.table_constraints JOIN information_schema.constraint_column_usage ON 1 = 1",
    ] {
        assert_eq!(
            catalog_classification(sql),
            CatalogStatement::Unsupported,
            "{sql}"
        );
    }
    assert_eq!(
        catalog_query("SELECT * FROM pg_catalog.pg_attribute JOIN pg_catalog.pg_index ON 1 = 1"),
        None,
        "a cross join is not the key-membership join"
    );
    assert_eq!(
        catalog_query(
            "SELECT * FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i ON a.attrelid = i.indrelid"
        ),
        None,
        "the key-membership conjunct is part of the shape"
    );
    assert_eq!(
        catalog_query("SELECT * FROM public.users"),
        None,
        "a qualified user table is still the user's"
    );
    assert_eq!(
        catalog_query("SELECT * FROM pg_catalog.pg_type JOIN public.users ON 1 = 1"),
        None,
        "a catalog relation joined to a user table is user SQL"
    );
    assert_eq!(
        catalog_query(r#"SELECT "current_schema" FROM (SELECT 1 AS "current_schema") AS u"#),
        None,
        "a derived table is a relation, however it is spelled"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() WHERE EXISTS (SELECT 1 FROM public.users)"),
        None,
        "a subquery reads a user table"
    );
    assert_eq!(
        catalog_query(r#"SELECT * FROM "INFORMATION_SCHEMA".tables"#),
        None,
        "a quoted schema is taken literally"
    );
    assert_eq!(
        catalog_query(r#"SELECT "current_schema""#),
        None,
        "a quoted identifier is a column, not the function"
    );
    assert_eq!(
        catalog_query(r#"SELECT "current_schema"()"#),
        Some(CatalogQuery::CurrentSchema),
        "a quoted call is the same built-in"
    );
    assert_eq!(
        catalog_query(
            "SELECT current_schema() WHERE EXISTS (SELECT 1 FROM (SELECT 1) AS u WHERE FALSE)"
        ),
        None,
        "a derived table inside a subquery is still a read"
    );
    assert_eq!(
        catalog_query("SELECT current_schema(), (SELECT x FROM (SELECT 1 AS x) AS u)"),
        None,
        "a projection subquery is a read"
    );
    assert_eq!(
        catalog_query(r#"SELECT public."current_schema"()"#),
        None,
        "a schema-qualified function is the user's"
    );
    assert_eq!(
        catalog_query(r#"SELECT pg_catalog."current_schema"()"#),
        Some(CatalogQuery::CurrentSchema),
        "the built-in names its own schema"
    );
    assert_eq!(
        catalog_query(r#"SELECT "current_schema"(1)"#),
        None,
        "the built-in takes no arguments"
    );
    assert_eq!(
        catalog_query(r#"SELECT "pg_catalog"."current_schema"()"#),
        Some(CatalogQuery::CurrentSchema),
        "quoting the schema does not change which schema it names"
    );
    assert_eq!(
        catalog_query(r#"SELECT "PG_CATALOG"."current_schema"()"#),
        None,
        "a quoted schema is the user's"
    );
    assert_eq!(
        catalog_query(r#"SELECT current_schema(), public."current_schema"()"#),
        None,
        "one user call makes the statement the user's"
    );
    assert_eq!(
        catalog_query("SELECT current_schema(), current_schema()"),
        None,
        "the answer is one column"
    );
    assert_eq!(
        catalog_query(
            "SELECT current_schema() HAVING EXISTS (SELECT 1 FROM (SELECT 1) AS u WHERE FALSE)"
        ),
        None,
        "a subquery in HAVING is a read too"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() LIMIT (SELECT 0 FROM (SELECT 1) AS u)"),
        None,
        "a subquery in LIMIT is a read too"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() OFFSET (SELECT 1 FROM (SELECT 1) AS u)"),
        None,
        "a subquery in OFFSET is a read too"
    );
    assert_eq!(
        catalog_query("SELECT current_schema() ORDER BY (SELECT 1 FROM (SELECT 1) AS u) LIMIT 0"),
        None,
        "a subquery in ORDER BY is a read too"
    );
}

/// A CTE body is walked like the statement itself: a derived table inside one
/// is a read.
#[test]
fn current_schema_with_derived_read_in_cte_is_not_catalog() {
    assert_eq!(
        catalog_query("WITH c AS (SELECT 1 FROM (SELECT 1) AS u) SELECT current_schema() LIMIT 0"),
        None
    );
}

/// A nested query makes the statement more than a flat projection, even one
/// that reads nothing: the outer row is not the whole answer.
#[test]
fn current_schema_with_relationless_exists_is_not_catalog() {
    assert_eq!(
        catalog_query("SELECT current_schema() WHERE EXISTS (SELECT 1 WHERE FALSE)"),
        None
    );
}

/// A parenthesized set operation is a body of its own; inside a CTE it must
/// still count as a read.
#[test]
fn current_schema_with_parenthesized_set_operation_in_cte_is_not_catalog() {
    assert_eq!(
        catalog_query("WITH c AS ((SELECT 1 UNION ALL SELECT 2)) SELECT current_schema() LIMIT 0"),
        None
    );
}

/// A `TABLE name` body names a relation the relation visitor does not report:
/// it must be a catalog relation, and it participates in the classification.
#[test]
fn a_table_body_naming_user_sql_is_not_catalog() {
    use crate::bridge::{catalog_query, CatalogQuery};

    // A user table, qualified or not.
    for sql in [
        "SELECT oid, typname FROM pg_catalog.pg_type WHERE EXISTS (TABLE public.users)",
        "SELECT t.oid FROM pg_catalog.pg_type AS t CROSS JOIN (TABLE public.users) AS u",
        "SELECT t.oid FROM pg_catalog.pg_type AS t WHERE EXISTS (TABLE \"PG_CATALOG\".users)",
        "SELECT t.oid FROM pg_catalog.pg_type AS t WHERE EXISTS (TABLE \"pg_catalog.extra\".users)",
    ] {
        assert_eq!(catalog_query(sql), None, "{sql}");
    }

    // A catalog relation, folded when unquoted. `pg_type` is answered from a
    // fixed list, so a predicate over it is the user's query; another catalog
    // relation is answered from live metadata, and its predicate is applied by
    // that handler.
    assert_eq!(
        catalog_query(
            "SELECT oid FROM pg_catalog.pg_indexes WHERE EXISTS (TABLE pg_catalog.pg_enum)"
        ),
        None,
        "a subquery is an operation the plan does not execute"
    );
    assert_eq!(
        catalog_query(
            "SELECT oid FROM pg_catalog.pg_indexes WHERE EXISTS (TABLE PG_CATALOG.pg_enum)"
        ),
        None,
        "a subquery is unplanned however the schema is spelled"
    );
    assert_eq!(
        catalog_query("SELECT oid FROM pg_catalog.pg_type WHERE EXISTS (TABLE pg_catalog.pg_type)"),
        None,
        "a predicate over the fixed type list is the user's query"
    );

    // Only an actual `TABLE` body names a relation: an unquoted relation
    // folds, and an alias called `table` does not change the answer.
    assert_eq!(
        catalog_query("SELECT oid FROM pg_catalog.pg_type WHERE EXISTS (TABLE pg_catalog.PG_ENUM)"),
        None,
        "a subquery is an operation the plan does not execute"
    );
    assert_eq!(
        catalog_query("SELECT oid AS table FROM pg_catalog.pg_type"),
        Some(CatalogQuery::PgTypes),
        "an alias called `table` is not a body"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type WHERE FALSE"),
        None,
        "a predicate over the fixed type list asks for rows it cannot have"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type LIMIT 5"),
        Some(CatalogQuery::PgTypes),
        "a row window over the fixed list is the caller's"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type LIMIT (1 + 1)"),
        None,
        "a bound this surface does not evaluate is not an unbounded list"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type WHERE oid > 20"),
        None,
        "a comparison the plan cannot apply is refused, not ignored"
    );
    assert_eq!(
        catalog_query("SELECT oid, typname FROM pg_catalog.pg_type WHERE oid = '20'"),
        Some(CatalogQuery::PgTypes),
        "an equality the plan applies is a plan"
    );
    assert_eq!(
        catalog_query("SELECT count(*) FROM pg_catalog.pg_type GROUP BY (typname IS NOT NULL)"),
        None,
        "a grouping over the fixed list is a count this answer cannot take"
    );
    assert_eq!(
        catalog_query(
            "SELECT table_name FROM information_schema.tables WHERE table_schema = 'public'"
        ),
        Some(CatalogQuery::InfoSchemaTables),
        "a live catalog's predicate is left to its handler"
    );
    // The plan applies the statement's own predicate, ordering and window to
    // the rows the handler emits, and its schema is the statement's whatever
    // the rows.
    let plan = catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type LIMIT 2 OFFSET 1")
        .expect("a plain type read is a plan");
    let applied = plan.apply(crate::encode::pg_type_rows());
    assert_eq!(applied.len(), 2);
    assert_eq!(
        applied[0]
            .iter()
            .find(|(slot, _)| slot == "pg_type.typname")
            .map(|(_, cell)| cell.clone()),
        Some(Cell::Text("int8".to_string())),
        "the offset skips the first row"
    );
    // An ordering compares the declared type, so numeric OIDs sort numerically
    // and a descending aliased key is descending.
    let ordered =
        catalog::catalog_plan("SELECT oid AS id FROM pg_catalog.pg_type ORDER BY id DESC")
            .expect("an ordered type read is a plan");
    let rows = ordered.apply(crate::encode::pg_type_rows());
    let ids: Vec<i64> = rows
        .iter()
        .map(|row| {
            row.iter()
                .find(|(slot, _)| slot == "pg_type.oid")
                .and_then(|(_, cell)| match cell {
                    Cell::Int(id) => Some(*id),
                    _ => None,
                })
                .expect("an oid is an integer")
        })
        .collect();
    let mut expected = ids.clone();
    expected.sort_unstable_by(|left, right| right.cmp(left));
    assert_eq!(ids, expected, "the answer follows the requested order");
    assert_eq!(ordered.schema(), vec![("id".to_string(), CellKind::Int)]);
    // A literal is bound to the slot's type: an integer column's bound is a
    // number, and a bound the column cannot hold is refused.
    let filtered = catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE oid = '20'")
        .expect("an integer equality is a plan");
    assert_eq!(
        filtered.equalities,
        vec![("pg_type.oid".to_string(), Cell::Int(20))],
        "the bound literal is the column's own type"
    );
    assert_eq!(
        catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE oid = 'abc'"),
        None,
        "a value the column cannot hold is not a plan"
    );
    assert_eq!(
        catalog_query("SELECT typname FROM pg_catalog.pg_type WHERE typname = 'x'"),
        Some(CatalogQuery::PgTypes),
        "a text equality binds as text"
    );
    assert_eq!(
        catalog_query("SELECT oid FROM pg_catalog.pg_type UNION DISTINCT TABLE public.user_oids"),
        None,
        "a set operator's `DISTINCT` still precedes a body"
    );
    assert_eq!(
        catalog_query("WITH c AS (SELECT oid FROM pg_catalog.pg_type) TABLE public.user_oids"),
        None,
        "the body after a CTE list is a body"
    );
    assert_eq!(
        catalog_query(
            "WITH c AS (SELECT oid FROM pg_catalog.pg_type), d AS (SELECT 1) TABLE public.user_oids"
        ),
        None,
        "a second CTE does not hide the body"
    );
    assert_eq!(
        catalog_query("WITH c(x) AS (SELECT oid FROM pg_catalog.pg_type) TABLE public.user_oids"),
        None,
        "a CTE column list does not hide the body"
    );
    assert_eq!(
        catalog_query(
            "WITH c AS MATERIALIZED (SELECT oid FROM pg_catalog.pg_type) TABLE public.user_oids"
        ),
        None,
        "a materialized CTE does not hide the body"
    );
    assert_eq!(
        catalog_query(
            "WITH materialized AS (SELECT oid FROM pg_catalog.pg_type) TABLE public.user_oids"
        ),
        None,
        "a CTE may be named `materialized`"
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.regclass")]
fn regclass_preserves_the_original_table_literal() {
    let table = |operand: &str| {
        let sql = format!(
            "SELECT a.attname FROM pg_index i JOIN pg_attribute a \
             ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indisprimary AND {operand}::ReGcLaSs = i.indrelid"
        );
        catalog::catalog_plan(&sql).and_then(|plan| plan.regclass)
    };
    for name in ["Users", "École", "K", "İstanbul", &"İ".repeat(11)] {
        assert_eq!(table(&format!("'{name}'")).as_deref(), Some(name));
    }
    assert_eq!(table("'O''Brien'::text").as_deref(), Some("O'Brien"));
    for operand in [
        "'Stores' /* outer /* ::regclass */ end */",
        "CAST('Stores' AS char(10))",
        "CAST('Stores' AS name)",
        "CAST('Stores' AS bpchar)",
        "CAST('Stores' AS varchar(10))",
        "CAST('Stores' AS CHARACTER VARYING (10))",
        "(CAST(N'Stores' AS pg_catalog.name)::varchar(10))",
        "E'Stores'::pg_catalog.bpchar(10)",
        "(('Stores'::TeXt))",
    ] {
        assert_eq!(table(operand).as_deref(), Some("Stores"), "{operand}");
    }
    for operand in [
        "Users",
        "Users::name",
        "foo('Stores' AS text)",
        "'Stores'::varchar(0)",
        "(SELECT 'Stores')",
        "CAST(Users AS bpchar)",
        "CAST(Users AS text)",
        "CAST(Users || 'Stores' AS name)",
        "(Users || E'Stores')::varchar(10)",
        "lower(N'Stores')::character varying",
        "LOWER('Stores')",
        "custom_fn('Stores')",
        "'Stores'::other.name",
        "'Stores'::other.text",
        "'Stores'::varchar(size)",
        "'Stores'::varchar(1 + 9)",
        "'Stores'::name(10)",
        "'Stores'::integer",
        "'Stores'::pg_catalog.character varying",
        "'Stores'::pg_catalog.char varying",
    ] {
        assert_eq!(table(operand), None, "{operand}");
    }
}

/// The table the PK lookup reads is the plan's bound `::regclass` conjunct:
/// the predicate's own cast, in the plan's own predicate.
#[test]
fn a_regclass_lookup_uses_the_indrelid_predicate() {
    let table =
        |sql: &str| catalog::catalog_plan(sql).and_then(|plan| plan.table().map(str::to_string));
    let join = "SELECT a.attname FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i \
                ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)";
    assert_eq!(
        table(&format!(
            "{join} WHERE i.indrelid = 'todo'::regclass AND i.indisprimary"
        )),
        Some("todo".to_string())
    );
    for literal in ["('K')", "'K'::text", "(('K'::TeXt))"] {
        assert_eq!(
            table(&format!(
                "{join} WHERE i.indrelid = {literal}::regclass AND i.indisprimary"
            ))
            .as_deref(),
            Some("K")
        );
    }
    assert_eq!(
        table(&format!(
            "{join} WHERE i.indrelid = '12'::int::regclass AND i.indisprimary"
        )),
        None
    );
    // Either operand order reads the same.
    assert_eq!(
        table(&format!(
            "{join} WHERE 'todo'::regclass = i.indrelid AND i.indisprimary"
        )),
        Some("todo".to_string())
    );
    // A disjunction is not a conjunct, so this statement is not a plan at all.
    assert_eq!(
        table(&format!(
            "{join} WHERE (i.indrelid = 'project'::regclass OR TRUE) AND i.indrelid = 'todo'::regclass"
        )),
        None
    );
    // A plan without a cast literal has no table to read.
    assert_eq!(table(&format!("{join} WHERE i.indisprimary")), None);
}

/// A quoted comment marker is a literal, not a table name, and a conjunct the
/// plan cannot execute refuses the statement rather than being dropped.
#[test]
fn a_regclass_lookup_ignores_comment_markers_in_literals() {
    let sql = "SELECT a.attname FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_index i \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
               WHERE '--' = '--' AND i.indrelid = 'todo'::regclass";
    assert_eq!(
        catalog::catalog_plan(sql).and_then(|plan| plan.table().map(str::to_string)),
        None,
        "the literal conjunct is not something this plan executes"
    );
}

#[test]
fn a_mutation_mentioning_the_catalog_still_translates_to_a_mutation() {
    let statement =
        sql_to_graphql("DELETE FROM users WHERE source = 'pg_catalog'").expect("translates");
    assert!(
        matches!(statement, SqlStatement::Mutation { .. }),
        "a delete stays a delete: {statement:?}"
    );
}

#[test]
fn discovery_checks_join_keys_and_namespace_exclusions() {
    let schemas = "SELECT s.nspname AS table_schema FROM pg_catalog.pg_namespace s \
        JOIN pg_catalog.pg_user u ON u.usesysid = s.nspowner \
        WHERE nspname NOT IN ('information_schema','pg_catalog','public') \
        AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp_%' ORDER BY table_schema";
    let public = || {
        vec![vec![(
            "pg_namespace.nspname".into(),
            Cell::Text("public".into()),
        )]]
    };
    assert!(catalog::catalog_plan(schemas)
        .unwrap()
        .apply(public())
        .is_empty());
    assert_eq!(
        catalog::catalog_plan(&schemas.replace("'public'", "'other'"))
            .unwrap()
            .apply(public()),
        public()
    );
    let enums = "SELECT n.nspname AS enum_schema, t.typname AS enum_name, e.enumlabel AS enum_value, e.enumsortorder AS sort_order \
        FROM pg_type t JOIN pg_enum e ON t.oid = e.enumtypid JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace \
        WHERE n.nspname = 'public' ORDER BY enum_schema, enum_name, sort_order";
    assert_eq!(catalog_query(enums), Some(CatalogQuery::EmptyRegistry));
    assert_eq!(
        catalog_query(&enums.replace("t.typnamespace", "t.oid")),
        None
    );
    assert_eq!(catalog_query(&schemas.replace("s.nspowner", "s.oid")), None);
    assert_eq!(catalog_query(&schemas.replace("pg_temp_%", "pub%")), None);
    assert_eq!(
        catalog_query("SELECT rolname FROM pg_roles HAVING COUNT(*) > 1"),
        None
    );
}

#[test]
fn relation_discovery_requires_enough_distinct_parameters_for_missing_kinds() {
    for (list, viable) in [
        ("$1", false),
        ("$1, $2, $1", false),
        ("'r', 'r', $1", false),
        ("'r', $1, $2", true),
        ("'r', 'v', $1", true),
        ("$1, $2, $3", true),
        ("'r', 'v', 'x'", false),
        ("'r', 'v', 'm'", true),
    ] {
        let sql = format!(
            "SELECT c.relname FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ({list})"
        );
        let fields = crate::encode::describe_system_catalog(&sql);
        assert_eq!(!fields.is_empty(), viable, "{sql}");
        assert_eq!(
            catalog::catalog_plan(&sql).is_some(),
            viable && !list.contains('$'),
            "{sql}"
        );
    }
}

#[test]
fn unplanned_catalog_statements_are_refused() {
    // The class/namespace discovery join does not expose a standalone pg_class.
    assert!(!is_system_catalog_query("SELECT * FROM pg_events"));
    assert!(matches!(
        crate::bridge::catalog_classification("SELECT * FROM pg_catalog.pg_class"),
        crate::bridge::CatalogStatement::Unsupported
    ));
    assert!(matches!(
        crate::bridge::catalog_classification("SELECT table_name FROM information_schema.tables"),
        crate::bridge::CatalogStatement::Planned(_)
    ));
}

/// Explicit harness probes, not the SQL generated internally by drizzle-kit.
#[test]
fn harness_catalog_queries_lower_to_plans() {
    use crate::bridge::CatalogQuery;

    for (sql, kind) in [
        (
            "SELECT table_name FROM information_schema.tables WHERE table_schema = 'public'",
            CatalogQuery::InfoSchemaTables,
        ),
        (
            "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
             WHERE table_schema = 'public' LIMIT 1",
            CatalogQuery::InfoSchemaColumns,
        ),
        (
            "SELECT oid, typname FROM pg_catalog.pg_type LIMIT 5",
            CatalogQuery::PgTypes,
        ),
        (
            "SELECT indexname FROM pg_catalog.pg_indexes \
             WHERE schemaname = 'public' ORDER BY indexname",
            CatalogQuery::PgIndexes,
        ),
        (
            "SELECT indexname FROM pg_indexes \
             WHERE schemaname = 'public' ORDER BY indexname",
            CatalogQuery::PgIndexes,
        ),
        (
            "SELECT tc.table_name, tc.constraint_name, ccu.table_name AS foreign_table_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.constraint_column_usage ccu \
               ON tc.constraint_name = ccu.constraint_name \
             WHERE tc.constraint_type = 'FOREIGN KEY' AND tc.table_schema = 'public'",
            CatalogQuery::ForeignKeys,
        ),
        (
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary \
             ORDER BY a.attname",
            CatalogQuery::PkColumns,
        ),
        (
            "SELECT a.attname FROM pg_index i \
             JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary ORDER BY a.attname",
            CatalogQuery::PkColumns,
        ),
    ] {
        assert_eq!(catalog_query(sql), Some(kind), "{sql}");
    }
}

/// The plan's filtering, ordering and window are what the answer is built
/// from: the handler's own rows are only the candidate set.
#[test]
fn the_plan_decides_the_rows_and_their_columns() {
    let plan = catalog::catalog_plan(
        "SELECT table_name AS name FROM information_schema.tables \
         WHERE table_schema = 'private'",
    )
    .expect("an equality over a live catalog is a plan");
    let rows = vec![
        vec![
            (
                "tables.table_schema".to_string(),
                Cell::Text("public".to_string()),
            ),
            (
                "tables.table_name".to_string(),
                Cell::Text("users".to_string()),
            ),
        ],
        vec![
            (
                "tables.table_schema".to_string(),
                Cell::Text("private".to_string()),
            ),
            (
                "tables.table_name".to_string(),
                Cell::Text("hidden".to_string()),
            ),
        ],
    ];
    let selected = plan.apply(rows);
    assert_eq!(selected.len(), 1, "only the private row satisfies the plan");
    assert_eq!(
        plan.schema(),
        vec![("name".to_string(), CellKind::Text)],
        "the described column is the statement's, aliased"
    );
}

/// A wildcard describes and executes the catalog's declared columns, with rows
/// or without: zero rows is an empty answer with the planned schema, not an
/// answer with no columns.
#[test]
fn a_wildcard_keeps_its_schema_with_no_rows() {
    let plan = catalog::catalog_plan("SELECT * FROM pg_catalog.pg_type LIMIT 0")
        .expect("a wildcard read is a plan");
    assert_eq!(
        plan.schema(),
        vec![
            ("oid".to_string(), CellKind::Int),
            ("typname".to_string(), CellKind::Text)
        ]
    );
    assert!(plan.apply(crate::encode::pg_type_rows()).is_empty());
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn catalog_signed_windows_describe_and_execute_the_same_rows() {
    let base = "SELECT typname FROM pg_catalog.pg_type ORDER BY oid";
    let ordered = catalog::catalog_plan(base)
        .unwrap()
        .apply(crate::encode::pg_type_rows());
    let raw = format!("{base} LIMIT $1 OFFSET $1");
    let signed = format!("{base} LIMIT +$1 OFFSET +$1");
    let params = [Some("+1".into())];
    let bound = substitute_params(&raw, &params);
    let signed_bound = substitute_params(&signed, &params);
    let direct = format!("{base} LIMIT +1 OFFSET +1");
    for sql in [&raw, &signed, &bound, &signed_bound, &direct] {
        let fields = crate::encode::describe_system_catalog(sql);
        assert_eq!(fields.len(), 1, "{sql}");
        assert_eq!(fields[0].name(), "typname");
    }
    for sql in [&raw, &signed] {
        assert!(catalog::catalog_plan(sql).is_none(), "{sql}");
    }
    for sql in [&bound, &signed_bound, &direct] {
        let plan = catalog::catalog_plan(sql).unwrap();
        assert_eq!(plan.apply(crate::encode::pg_type_rows()), ordered[1..2]);
    }
}

#[test]
#[cfg(target_pointer_width = "64")]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn catalog_windows_accept_the_bigint_maximum() {
    let plan = catalog::catalog_plan(
        "SELECT oid FROM pg_catalog.pg_type LIMIT 9223372036854775807 OFFSET '+9223372036854775807'",
    )
    .unwrap();
    assert_eq!(plan.limit, Some(i64::MAX as usize));
    assert_eq!(plan.offset, Some(i64::MAX as usize));
}

/// A bound this surface cannot represent is refused, not dropped: an answer
/// that ignores it returns more rows than the statement asked for.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn an_unrepresentable_bound_is_refused() {
    for sql in [
        "SELECT oid FROM pg_catalog.pg_type LIMIT -1",
        "SELECT oid FROM pg_catalog.pg_type LIMIT +'-1'",
        "SELECT oid FROM pg_catalog.pg_type OFFSET +'-1'",
        "SELECT oid FROM pg_catalog.pg_type LIMIT -$1",
        "SELECT oid FROM pg_catalog.pg_type OFFSET -$1",
        "SELECT oid FROM pg_catalog.pg_type LIMIT 1.5",
        "SELECT oid FROM pg_catalog.pg_type OFFSET '+2x'",
        "SELECT oid FROM pg_catalog.pg_type LIMIT '-1'",
        "SELECT oid FROM pg_catalog.pg_type LIMIT 9223372036854775808",
        "SELECT oid FROM pg_catalog.pg_type OFFSET 9223372036854775808",
        "SELECT oid FROM pg_catalog.pg_type OFFSET '+9223372036854775808'",
        "SELECT oid FROM pg_catalog.pg_type LIMIT 99999999999999999999999",
    ] {
        assert!(
            crate::encode::describe_system_catalog(sql).is_empty(),
            "{sql}"
        );
        assert_eq!(catalog_query(sql), None, "{sql}");
    }
}

/// A predicate or sort key the plan cannot bind is refused: a column the
/// statement's sources do not declare, or one two sources both have.
#[test]
fn an_unbound_column_is_refused() {
    for sql in [
        "SELECT nope FROM pg_catalog.pg_type",
        "SELECT oid FROM pg_catalog.pg_type ORDER BY nope",
        "SELECT oid FROM pg_catalog.pg_type WHERE oid > 20",
        "SELECT oid FROM pg_catalog.pg_type WHERE oid = typname",
    ] {
        assert_eq!(catalog_query(sql), None, "{sql}");
    }
}

/// The composite-PK join is the key-membership join: an equijoin alone is a
/// different query, and a join that is neither named shape is refused.
#[test]
fn a_partial_pk_join_is_refused() {
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_index i ON a.attrelid = i.indrelid"
        ),
        None,
        "the key-membership conjunct is part of the shape"
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary \
             ORDER BY a.attname"
        ),
        Some(CatalogQuery::PkColumns),
        "the whole probe is the plan"
    );
}

#[test]
#[mantra_macros::req_test(
    "defra.pg_compat.catalog.routing",
    "defra.pg_compat.catalog.projection"
)]
fn unplanned_catalog_operations_are_refused() {
    for sql in [
        "(WITH c AS (SELECT * FROM missing_table) SELECT oid FROM pg_catalog.pg_type)",
        "((WITH c AS (UPDATE users SET name = 'x' RETURNING *) SELECT oid FROM pg_type))",
        "WITH c AS (SELECT 1) SELECT current_schema()",
        "(WITH c AS (SELECT 1) SELECT current_schema())",
        "SELECT current_schema() FILTER (WHERE false)",
        "SELECT current_schema() OVER ()",
        "SELECT TOP 0 current_schema()",
        "SELECT TOP 0 typname FROM pg_catalog.pg_type",
        "SELECT typname FROM pg_catalog.pg_type WITH (NOLOCK)",
        "SELECT c.relname FROM pg_class c GLOBAL JOIN pg_namespace n ON c.relnamespace = n.oid",
        "SELECT a.attname FROM pg_attribute a JOIN pg_index i ON a.attrelid = i.indrelid",
        "SELECT a.attname FROM pg_attribute a JOIN pg_index i \
         ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indrelid = 'todo'::regclass AND i.indisprimary AND i.indisprimary = 42",
        "SELECT a.attname FROM pg_attribute a JOIN pg_index i \
         ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) WHERE i.indisprimary",
        "SELECT * FROM pg_catalog.pg_class",
        "SELECT oid FROM pg_catalog.pg_type WHERE oid > 20",
        "SELECT count(*) FROM pg_catalog.pg_type GROUP BY typname",
        "SELECT typname FROM pg_catalog.pg_type HAVING COUNT(*) = 1",
        "SELECT oid, typname FROM pg_catalog.pg_type LIMIT (1 + 1)",
        "SELECT * FROM pg_catalog.pg_type UNION SELECT * FROM pg_catalog.pg_enum",
        "WITH c AS (SELECT oid FROM pg_catalog.pg_type) SELECT * FROM c",
        "SELECT * FROM pg_catalog.pg_type FOR UPDATE",
        "SELECT oid, typname INTO TEMP t FROM pg_catalog.pg_type",
        "SELECT oid FROM pg_catalog.pg_type WITH ORDINALITY",
    ] {
        assert!(
            crate::encode::describe_system_catalog(sql).is_empty(),
            "{sql}"
        );
        assert_eq!(catalog_query(sql), None, "{sql}");
        assert_eq!(
            catalog_classification(sql),
            CatalogStatement::Unsupported,
            "{sql}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn catalog_predicate_groups_preserve_binding() {
    let grouped = catalog::catalog_plan(
        "SELECT table_name FROM information_schema.tables WHERE ((table_schema) = ('public') AND (table_name = 'todo'))"
    ).unwrap();
    assert_eq!(
        grouped.equalities,
        [
            ("tables.table_schema".into(), Cell::Text("public".into())),
            ("tables.table_name".into(), Cell::Text("todo".into())),
        ]
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_index i JOIN pg_attribute a \
         ON ((a.attrelid = i.indrelid) AND (a.attnum = ANY(i.indkey))) \
         WHERE ((i.indrelid = ('todo'::regclass)) AND (i.indisprimary))"
        ),
        Some(CatalogQuery::PkColumns)
    );
    assert_eq!(
        catalog_query(
            "SELECT tc.table_name FROM information_schema.table_constraints tc \
         JOIN information_schema.constraint_column_usage ccu \
         ON (tc.constraint_name = ccu.constraint_name) WHERE (tc.constraint_type = 'FOREIGN KEY')"
        ),
        Some(CatalogQuery::ForeignKeys)
    );
    let bootstrap = "SELECT b.oid, b.typarray FROM pg_type a LEFT OUTER JOIN pg_type b \
        ON ((b.oid) = (a.typelem)) WHERE ((a.typcategory) = ('A')) \
        GROUP BY b.oid, b.typarray ORDER BY b.oid";
    let plan = catalog::catalog_plan(bootstrap).unwrap();
    assert_eq!(plan.kind, CatalogQuery::PgTypeArrayTypes);
    assert_eq!(
        Some(plan),
        catalog::catalog_plan(&bootstrap.replace("LEFT OUTER", "LEFT"))
    );
    assert_eq!(
        catalog_query(&bootstrap.replace("LEFT OUTER", "INNER")),
        None
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn catalog_null_ordering() {
    for (order, expected) in [
        ("ASC", [Some(""), Some("b"), None]),
        ("ASC NULLS FIRST", [None, Some(""), Some("b")]),
        ("ASC NULLS LAST", [Some(""), Some("b"), None]),
        ("DESC", [None, Some("b"), Some("")]),
        ("DESC NULLS FIRST", [None, Some("b"), Some("")]),
        ("DESC NULLS LAST", [Some("b"), Some(""), None]),
    ] {
        let plan = catalog::catalog_plan(&format!(
            "SELECT table_name FROM information_schema.tables ORDER BY table_name {order}"
        ))
        .unwrap();
        let row = |s: &str| vec![("tables.table_name".into(), Cell::Text(s.into()))];
        let rows = plan.apply(vec![vec![], row("b"), row("")]);
        let actual: Vec<_> = rows
            .iter()
            .map(|row| row.first().map(|(_, cell)| cell.text()))
            .collect();
        assert_eq!(actual, expected.map(|s| s.map(String::from)), "{order}");
    }
}

/// The FK discovery plan projects the source table's name and the target's,
/// which are different columns of different sources: the joined answer carries
/// both, and the predicates select it.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.definition")]
fn catalog_discovery_returns_source_and_target() {
    let plan = catalog::catalog_plan(
        "SELECT tc.table_name, tc.constraint_name, ccu.table_name AS foreign_table_name \
         FROM information_schema.table_constraints tc \
         JOIN information_schema.constraint_column_usage ccu \
           ON tc.constraint_name = ccu.constraint_name \
         WHERE tc.constraint_type = 'FOREIGN KEY' AND tc.table_schema = 'public'",
    )
    .expect("the FK discovery statement is a plan");
    // One constraint, `session → project`, as the handler's rows carry it.
    let rows = crate::handler::catalog::fk_rows(&[crate::metadata::ForeignKeyInfo {
        constraint_name: "session_project_fk".to_string(),
        from_table: "session".to_string(),
        from_column: "project_id".to_string(),
        to_table: "project".to_string(),
        to_column: "id".to_string(),
        on_delete_cascade: false,
        from_collection: None,
        to_collection: None,
    }]);
    let selected = plan.apply(rows);
    assert_eq!(selected.len(), 1, "the FK row satisfies both predicates");
    let cell = |slot: &str| {
        selected[0]
            .iter()
            .find(|(name, _)| name == slot)
            .map(|(_, cell)| cell.text())
    };
    assert_eq!(
        cell("table_constraints.table_name").as_deref(),
        Some("session")
    );
    assert_eq!(
        cell("constraint_column_usage.table_name").as_deref(),
        Some("project"),
        "the aliased projection is the target table, not the source's"
    );
    assert_eq!(
        plan.schema()
            .into_iter()
            .map(|(output, _)| output)
            .collect::<Vec<_>>(),
        vec!["table_name", "constraint_name", "foreign_table_name"]
    );

    // The composite-PK probe's own predicates are columns its rows carry: a
    // primary-key row satisfies `indisprimary`.
    let pk = catalog::catalog_plan(
        "SELECT a.attname FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indrelid = 'todo'::regclass AND i.indisprimary \
         ORDER BY a.attname",
    )
    .expect("the PK probe is a plan");
    let mut key = schema::IndexDescription::new("todo_pkey")
        .with_field("session_id", false)
        .with_field("position", false);
    key.unique = true;
    let indexes = [key];
    let selected: Vec<String> = pk
        .apply(crate::handler::catalog::pk_rows("todo", &indexes))
        .iter()
        .map(|row| {
            row.iter()
                .find(|(slot, _)| slot == "pg_attribute.attname")
                .map(|(_, cell)| cell.text())
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(
        selected,
        vec!["position".to_string(), "session_id".to_string()],
        "the primary-key rows, ordered by the statement"
    );
}

/// Describe and Execute answer the same columns: the plan's schema is the
/// statement's projection, with rows and without.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.projection")]
fn catalog_describe_matches_execute() {
    let described = crate::encode::describe_system_catalog("SELECT current_schema() AS schema");
    assert_eq!(
        described
            .iter()
            .map(|field| field.name().to_string())
            .collect::<Vec<_>>(),
        vec!["schema"]
    );
    let plan =
        catalog::catalog_plan("SELECT current_schema() AS schema").expect("the scalar is a plan");
    let applied = plan.apply(vec![vec![(
        "current_schema".to_string(),
        Cell::Text("public".to_string()),
    )]]);
    assert_eq!(applied.len(), 1);
    assert_eq!(
        applied[0]
            .iter()
            .find(|(slot, _)| slot == "current_schema")
            .map(|(_, cell)| cell.text())
            .as_deref(),
        Some("public")
    );

    // A wildcard probe describes the catalog's declared columns even when its
    // window selects none of them.
    let described =
        crate::encode::describe_system_catalog("SELECT * FROM pg_catalog.pg_type LIMIT 0");
    assert_eq!(
        described
            .iter()
            .map(|field| field.name())
            .collect::<Vec<_>>(),
        vec!["oid", "typname"]
    );
}

/// A prepared statement describes from its shape, where values are still
/// placeholders, and executes from the substituted text. Both name the same
/// columns, so a client sees one schema for both phases.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn catalog_describe_and_execute_agree_across_prepare() {
    let raw = "SELECT oid, typname FROM pg_catalog.pg_type WHERE typname = $1 LIMIT $2";
    let described = crate::encode::describe_system_catalog(raw);
    assert_eq!(
        described
            .iter()
            .map(|field| field.name())
            .collect::<Vec<_>>(),
        vec!["oid", "typname"],
        "the shape describes the statement's own projection"
    );
    assert!(
        is_system_catalog_query(raw),
        "a prepared catalog statement stays the catalog handler's"
    );
    // The placeholder is not a value, so the raw text has no executable plan.
    assert_eq!(catalog_query(raw), None);
    // Execute sees the values and takes the same plan.
    let substituted =
        crate::bridge::substitute_params(raw, &[Some("text".to_string()), Some("2".to_string())]);
    let plan = catalog::catalog_plan(&substituted).expect("the substituted text is a plan");
    assert_eq!(
        plan.schema()
            .into_iter()
            .map(|(output, _)| output)
            .collect::<Vec<_>>(),
        vec!["oid", "typname"],
        "Describe and Execute name the same columns"
    );
}

/// Foreign-key metadata may repeat a constraint name, and the join reads the
/// constraint name: one row per foreign key, not one per distinct name.
#[test]
fn catalog_discovery_keeps_repeated_constraint_names() {
    use crate::metadata::ForeignKeyInfo;
    let fk = |from: &str, to: &str| ForeignKeyInfo {
        constraint_name: "fk".to_string(),
        from_table: from.to_string(),
        from_column: "id".to_string(),
        to_table: to.to_string(),
        to_column: "id".to_string(),
        on_delete_cascade: false,
        from_collection: None,
        to_collection: None,
    };
    let plan = catalog::catalog_plan(
        "SELECT tc.table_name, ccu.table_name AS foreign_table_name \
         FROM information_schema.table_constraints tc \
         JOIN information_schema.constraint_column_usage ccu \
           ON tc.constraint_name = ccu.constraint_name \
         WHERE tc.constraint_type = 'FOREIGN KEY' AND tc.table_schema = 'public'",
    )
    .expect("the FK statement is a plan");
    let rows = crate::handler::catalog::fk_rows(&[fk("session", "project"), fk("part", "message")]);
    let selected: Vec<String> = plan
        .apply(rows)
        .iter()
        .map(|row| {
            row.iter()
                .find(|(slot, _)| slot == "constraint_column_usage.table_name")
                .map(|(_, cell)| cell.text())
                .unwrap_or_default()
        })
        .collect();
    // The admitted SQL equijoins on the constraint name alone, so each source
    // row pairs with every usage row of that name: two constraints sharing a
    // name give four rows, not two.
    assert_eq!(
        selected,
        vec![
            "project".to_string(),
            "message".to_string(),
            "project".to_string(),
            "message".to_string()
        ],
        "the join's own cardinality, not one row per metadata record"
    );
}

/// postgres.js's array bootstrap is a plan over the type registry, not an
/// unconditional empty answer and not a general grouping exception: it binds,
/// selects the array categories, sorts by the projected type oid, and names the
/// same two columns it projects.
#[test]
fn the_array_type_bootstrap_is_a_plan() {
    let sql = "select b.oid, b.typarray \
      from pg_catalog.pg_type a \
      left join pg_catalog.pg_type b on b.oid = a.typelem \
      where a.typcategory = 'A' \
      group by b.oid, b.typarray \
      order by b.oid";
    let plan = catalog::catalog_plan(sql).expect("the bootstrap is a plan");
    assert_eq!(plan.kind, CatalogQuery::PgTypeArrayTypes);
    assert_eq!(
        plan.schema()
            .into_iter()
            .map(|(output, _)| output)
            .collect::<Vec<_>>(),
        vec!["oid", "typarray"]
    );
    let rows = crate::encode::pg_type_array_rows();
    let applied = plan.apply(rows);
    assert_eq!(applied.len(), 12, "every array category is answered");
    let oids: Vec<i64> = applied
        .iter()
        .map(|row| {
            row.iter()
                .find(|(slot, _)| slot.ends_with(".typelem"))
                .and_then(|(_, cell)| match cell {
                    Cell::Int(value) => Some(*value),
                    _ => None,
                })
                .expect("an element oid")
        })
        .collect();
    let mut sorted = oids.clone();
    sorted.sort_unstable();
    assert_eq!(oids, sorted, "the answer is ordered as the statement asks");
    // The same statement without the join's shape is refused, not admitted as
    // a grouping exception.
    assert_eq!(
        catalog_query(
            "select b.oid, b.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             group by b.oid, b.typarray order by b.oid"
        ),
        None,
        "the category predicate is part of the shape"
    );
}

/// A `::regclass` comparison is a table reference only for the column that
/// means one, and two proposals are not a plan: the answer would read one
/// table and drop the other predicate.
#[test]
fn a_regclass_comparison_must_name_the_index_relation() {
    assert_eq!(
        catalog_query("SELECT typname FROM pg_catalog.pg_type WHERE oid = 'todo'::regclass"),
        None,
        "a type oid is not a table reference"
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indrelid = 'other'::regclass"
        ),
        None,
        "one probe reads one table"
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey)"
        ),
        None,
        "the probe names its table"
    );
}

/// The key-membership test binds both operands: a comparison against another
/// column is not this join.
#[test]
fn key_membership_binds_both_operands() {
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attname = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary"
        ),
        None,
        "the attribute number, not its name, is what the key array holds"
    );
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum > ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary"
        ),
        None,
        "key membership is equality"
    );
}

/// An output alias shadows an input column in `ORDER BY`, as SQL resolves it:
/// sorting by the projected name sorts what the answer carries.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn an_output_alias_decides_the_ordering() {
    for key in ["oid", "((oid))"] {
        let sql =
            format!("SELECT typname AS oid FROM pg_catalog.pg_type ORDER BY {key} DESC LIMIT 1");
        let plan = catalog::catalog_plan(&sql).expect("an aliased ordering is a plan");
        assert_eq!(plan.ordering, vec![("pg_type.typname".to_string(), true)]);
    }
}

/// The array bootstrap binds the aliases the statement wrote, and refuses a
/// projection its row producer does not supply.
#[test]
fn the_array_bootstrap_binds_its_own_aliases() {
    let renamed = "select y.oid, y.typarray \
      from pg_catalog.pg_type x \
      left join pg_catalog.pg_type y on y.oid = x.typelem \
      where x.typcategory = 'A' \
      group by y.oid, y.typarray order by y.oid";
    let plan = catalog::catalog_plan(renamed).expect("the aliases are the statement's own");
    // The rows are keyed by the producer's stable slots, not the statement's
    // aliases, so a renamed query still reads them.
    let rows = plan.apply(vec![vec![
        ("a.typelem".to_string(), Cell::Int(25)),
        ("a.typcategory".to_string(), Cell::Text("A".to_string())),
        ("b.typarray".to_string(), Cell::Int(1009)),
        ("b.oid".to_string(), Cell::Int(25)),
    ]]);
    assert_eq!(
        rows.len(),
        1,
        "the renamed sources bind to the producer's own slots"
    );

    assert_eq!(
        catalog_query(
            "select b.typname, b.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             where a.typcategory = 'A' \
             group by b.typname, b.typarray order by b.typname"
        ),
        None,
        "the row producer has no `typname` for the array side"
    );
}

/// A prepared wildcard keeps its row description: the shape has the window,
/// whose value Execute supplies.
#[test]
fn a_prepared_catalog_wildcard_keeps_its_row_description() {
    let raw = "SELECT * FROM pg_catalog.pg_type LIMIT $1";
    assert_eq!(
        crate::encode::describe_system_catalog(raw)
            .into_iter()
            .map(|field| field.name().to_string())
            .collect::<Vec<_>>(),
        vec!["oid".to_string(), "typname".to_string()]
    );
    assert_eq!(
        catalog_query(raw),
        None,
        "the unsubstituted text has no bound value to execute"
    );
    let bound = crate::bridge::substitute_params(raw, &[Some("5".to_string())]);
    assert_eq!(catalog_query(&bound), Some(CatalogQuery::PgTypes));
}

/// Substitution leaves quoted text alone: a `$1` in a literal or a quoted
/// identifier is the statement's own.
#[test]
fn substitution_does_not_rewrite_quoted_text() {
    assert_eq!(
        crate::bridge::substitute_params(
            "SELECT '$1' AS a, x $1 FROM t WHERE name = 'it''s $2' AND b = $2",
            &[Some("one".to_string()), Some("two".to_string())]
        ),
        "SELECT '$1' AS a, x 'one' FROM t WHERE name = 'it''s $2' AND b = 'two'"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT 1 -- $1\n", &[Some("one".to_string())]),
        "SELECT 1 -- $1\n"
    );
}

/// A quoted output alias is literally itself, so it does not shadow an input
/// column of a different case; and two outputs under one ordering name are
/// ambiguous rather than silently the first.
#[test]
fn a_quoted_alias_does_not_shadow_a_different_name() {
    let plan =
        catalog::catalog_plan("SELECT typname AS \"OID\" FROM pg_catalog.pg_type ORDER BY oid")
            .expect("the ordering resolves to the input column");
    assert_eq!(
        plan.ordering,
        vec![("pg_type.oid".to_string(), false)],
        "`\"OID\"` is not the input `oid`"
    );
    assert_eq!(
        catalog_query("SELECT typname AS oid, typname AS oid FROM pg_catalog.pg_type ORDER BY oid"),
        None,
        "two outputs under one ordering name are ambiguous"
    );
}

/// A subquery of the scalar call still narrows: only the root's own window is
/// the plan's.
#[test]
fn a_nested_scalar_query_is_not_widened() {
    assert_eq!(
        catalog_query("SELECT (SELECT current_schema() LIMIT 1)"),
        None,
        "an inner window is not the plan's"
    );
}

/// Substitution copies untouched text verbatim, so multi-byte characters
/// survive, and a parameter inside a dollar-quoted body is not one.
#[test]
fn substitution_preserves_untouched_text() {
    // An in-range placeholder inside protected text stays text.
    assert_eq!(
        crate::bridge::substitute_params(
            "SELECT 'café' AS a, $1 AS b, $$ $1 $$ AS c, /* $1 */ $1 AS d",
            &[Some("bound".to_string())]
        ),
        "SELECT 'café' AS a, 'bound' AS b, $$ $1 $$ AS c, /* $1 */ 'bound' AS d"
    );
    assert_eq!(
        crate::bridge::count_params("SELECT $$ $9 $$ AS a, $1 AS b").unwrap(),
        1,
        "a placeholder inside a dollar-quoted body is the statement's own"
    );
    assert_eq!(
        crate::bridge::count_params("SELECT /* $1 /* $2 */ $3 */ $4").unwrap(),
        4,
        "a nested block comment ends at its own closing marker"
    );
}

/// The array bootstrap's rows are keyed by the producer's slots, so a renamed
/// query reads them, and a projection the producer lacks is refused.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn array_bootstrap_rows_are_producer_keyed() {
    let plan = catalog::catalog_plan(
        "select y.oid, y.typarray from pg_catalog.pg_type x \
         left join pg_catalog.pg_type y on y.oid = x.typelem \
         where x.typcategory = 'A' \
         group by y.oid, y.typarray order by y.oid",
    )
    .expect("a renamed bootstrap is a plan");
    let slots: Vec<&str> = plan.projection.iter().map(|o| o.slot.as_str()).collect();
    assert_eq!(
        slots,
        vec!["b.oid", "b.typarray"],
        "the producer's own slots"
    );

    // Exactly one `oid` and one `typarray`: the repeated pair is refused.
    let repeated = "select y.oid, y.oid from pg_catalog.pg_type x \
         left join pg_catalog.pg_type y on y.oid = x.typelem \
         where x.typcategory = 'A' \
         group by y.oid, y.oid order by y.oid";
    assert_eq!(
        catalog::catalog_plan(repeated),
        None,
        "a repeated column is not the pair"
    );

    // An alias that shadows the input key is what `ORDER BY oid` sorts by.
    let shadowed = "select y.typarray AS oid, y.oid AS typarray \
         from pg_catalog.pg_type x \
         left join pg_catalog.pg_type y on y.oid = x.typelem \
         where x.typcategory = 'A' \
         group by y.typarray, y.oid order by";
    for key in ["oid", "(oid)"] {
        let plan = catalog::catalog_plan(&format!("{shadowed} {key}"))
            .expect("the aliased pair is the bootstrap");
        assert_eq!(plan.ordering, vec![("b.typarray".to_string(), false)]);
    }

    // A sort key the producer does not emit is refused, not compared as empty.
    let unreadable = "select y.oid, y.typarray from pg_catalog.pg_type x \
         left join pg_catalog.pg_type y on y.oid = x.typelem \
         where x.typcategory = 'A' \
         group by y.oid, y.typarray order by y.typname";
    assert_eq!(
        catalog::catalog_plan(unreadable),
        None,
        "a sort key the producer lacks is refused"
    );
}

/// A PK plan answers only primary-key rows, so its `indisprimary` conjunct is
/// part of the shape: without it the producer cannot answer.
#[test]
fn the_pk_probe_requires_its_primary_key_predicate() {
    assert_eq!(
        catalog_query(
            "SELECT a.attname FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass"
        ),
        None,
        "the producer reads primary keys only, so the predicate is the shape"
    );
}

/// A shape is not an executable plan: a simple-query statement whose values
/// were never bound is refused, not answered with an empty success.
#[test]
fn an_unbound_catalog_statement_is_unsupported() {
    use crate::bridge::CatalogStatement;

    assert!(matches!(
        crate::bridge::catalog_classification("SELECT * FROM pg_catalog.pg_type LIMIT $1"),
        CatalogStatement::Unsupported
    ));
    assert!(matches!(
        crate::bridge::catalog_classification("SELECT * FROM pg_catalog.pg_type LIMIT 5"),
        CatalogStatement::Planned(_)
    ));
    // Describe still sees the shape, so a client gets the row description it
    // will execute against.
    assert!(
        !crate::encode::describe_system_catalog("SELECT * FROM pg_catalog.pg_type LIMIT $1")
            .is_empty()
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.prepared")]
fn prepared_catalog_in_describes_without_executing_placeholders() {
    for predicate in ["IN ($1)", "NOT IN ('other', ($1))"] {
        let raw = format!(
            "SELECT table_name FROM information_schema.tables WHERE table_schema {predicate}"
        );
        let fields = crate::encode::describe_system_catalog(&raw);
        assert_eq!(
            fields.iter().map(|field| field.name()).collect::<Vec<_>>(),
            ["table_name"]
        );
        assert!(catalog::catalog_plan(&raw).is_none());
        let bound = crate::bridge::substitute_params(&raw, &[Some("public".into())]);
        let plan = catalog::catalog_plan(&bound).unwrap();
        assert_eq!(plan.schema()[0].0, "table_name");
        let numeric = substitute_params(&raw, &[Some("123".into())]);
        let portal = crate::encode::describe_system_catalog(&numeric);
        assert_eq!(portal.len(), 1);
        assert_eq!(portal[0].name(), "table_name");
        let plan = catalog::catalog_plan(&numeric).unwrap();
        let rows = vec![vec![(
            "tables.table_name".into(),
            Cell::Text("users".into()),
        )]];
        assert_eq!(plan.apply(rows).is_empty(), predicate == "IN ($1)");
        let null = crate::bridge::substitute_params(&raw, &[None]);
        assert!(catalog::catalog_plan(&null).is_none());
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.routing")]
fn array_bootstrap_refuses_sampling_either_source() {
    let bootstrap = |left: &str, right: &str| {
        format!(
            "SELECT b.oid, b.typarray FROM pg_catalog.pg_type a {left} \
             LEFT JOIN pg_catalog.pg_type b {right} ON b.oid = a.typelem \
             WHERE a.typcategory = 'A' GROUP BY b.oid, b.typarray ORDER BY b.oid"
        )
    };
    assert!(catalog::catalog_plan(&bootstrap("", "")).is_some());
    let sample = "TABLESAMPLE SYSTEM (0)";
    for sql in [bootstrap(sample, ""), bootstrap("", sample)] {
        assert_eq!(
            catalog_classification(&sql),
            CatalogStatement::Unsupported,
            "{sql}"
        );
    }
}

#[test]
fn array_bootstrap_refuses_ordinality_on_either_source() {
    for sql in [
        "SELECT b.oid, b.typarray FROM pg_catalog.pg_type WITH ORDINALITY \
         LEFT JOIN pg_catalog.pg_type b ON b.oid = pg_type.typelem \
         WHERE pg_type.typcategory = 'A' GROUP BY b.oid, b.typarray ORDER BY b.oid",
        "SELECT pg_type.oid, pg_type.typarray FROM pg_catalog.pg_type a \
         LEFT JOIN pg_catalog.pg_type WITH ORDINALITY ON pg_type.oid = a.typelem \
         WHERE a.typcategory = 'A' GROUP BY pg_type.oid, pg_type.typarray ORDER BY pg_type.oid",
    ] {
        assert!(catalog::catalog_plan(&sql.replace(" WITH ORDINALITY", "")).is_some());
        assert_eq!(
            catalog_classification(sql),
            CatalogStatement::Unsupported,
            "{sql}"
        );
    }
}

/// A prepared PK probe describes its shape and refuses only at Execute.
#[test]
fn prepared_pk_shape_requires_binding_only_at_execute() {
    let raw = "SELECT a.attname FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indrelid = $1::regclass AND i.indisprimary = $2";
    assert_eq!(
        crate::encode::describe_system_catalog(raw)
            .into_iter()
            .map(|field| field.name().to_string())
            .collect::<Vec<_>>(),
        vec!["attname"],
        "Describe lowers the shape, without the values"
    );
    for name in ["123", "00123", "-12", "1.5", "1e3"] {
        let bound = substitute_params(raw, &[Some(name.into()), Some("true".into())]);
        let plan = catalog::catalog_plan(&bound).expect("a numeric name is still text");
        assert_eq!(plan.table(), Some(name));
    }
    assert_eq!(catalog_query(raw), None, "the unbound text has no plan");
    let bound = crate::bridge::substitute_params(raw, &[None, Some("true".to_string())]);
    assert!(
        catalog::catalog_plan(&bound).is_none(),
        "a NULL table names no table"
    );
}

/// The PK join's operands are conditions, not readable columns.
#[test]
fn pk_join_operands_are_not_readable() {
    let probe = |projection: &str| {
        format!(
            "SELECT {projection} FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_attribute a \
               ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = 'todo'::regclass AND i.indisprimary"
        )
    };
    assert_eq!(catalog_query(&probe("i.indkey")), None, "not a column");
    assert_eq!(catalog_query(&probe("a.attnum")), None, "not a column");
    assert_eq!(
        catalog_query(&probe("a.attname")),
        Some(CatalogQuery::PkColumns),
        "the attribute's name is what the probe answers"
    );
    // And ordering follows the same rule.
    let ordered = format!("{} ORDER BY a.attnum", probe("a.attname"));
    assert_eq!(catalog_query(&ordered), None, "not a sort key");
}

/// A quoted alias is SQL syntax: the wire field is its contents, and a bare
/// ordering name resolves against a *folded* alias, not a quoted one.
#[test]
fn catalog_aliases_use_sql_identifier_names() {
    let plan = catalog::catalog_plan("SELECT typname AS \"OID\" FROM pg_catalog.pg_type")
        .expect("an aliased projection is a plan");
    assert_eq!(plan.projection[0].output, "OID", "no quote characters");
    // An unquoted alias folds to its lowercase name.
    let plan = catalog::catalog_plan("SELECT typname AS OID FROM pg_catalog.pg_type")
        .expect("an unquoted alias is a plan");
    assert_eq!(plan.projection[0].output, "oid", "the folded name");

    let plan = catalog::catalog_plan("SELECT typname AS oid FROM pg_catalog.pg_type ORDER BY oid")
        .expect("a folded alias the key names");
    assert_eq!(
        plan.ordering,
        vec![("pg_type.typname".to_string(), false)],
        "the bare key names the alias"
    );
    // A quoted key is literal, so it names only that exact spelling: `"oid"`
    // is the folded alias, `"OID"` is not.
    let plan =
        catalog::catalog_plan("SELECT typname AS oid FROM pg_catalog.pg_type ORDER BY \"oid\"")
            .expect("a quoted key of the alias's spelling names it");
    assert_eq!(
        plan.ordering,
        vec![("pg_type.typname".to_string(), false)],
        "`\"oid\"` is the folded alias"
    );
    // `"OID"` names neither the folded alias nor an input column: a quoted
    // name is literal, so the statement is refused rather than sorted by a
    // different column.
    assert_eq!(
        catalog::catalog_plan("SELECT typname AS oid FROM pg_catalog.pg_type ORDER BY \"OID\"",),
        None,
        "`\"OID\"` names nothing here"
    );
    // The scalar call folds its alias too.
    assert_eq!(
        catalog::catalog_plan("SELECT current_schema() AS Mixed")
            .expect("a renamed scalar call")
            .projection[0]
            .output,
        "mixed"
    );
}

/// A parameter is a whole token: `col$1` is an identifier, and an `E'…'`
/// string's backslash escape does not end the string.
#[test]
fn a_parameter_is_a_whole_token() {
    assert_eq!(
        crate::bridge::substitute_params("SELECT $1 AS col$1", &[Some("v".into())]),
        "SELECT 'v' AS col$1",
        "the second `$1` is part of the name"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT E'it\\'s $1', $1", &[Some("v".into())]),
        "SELECT E'it\\'s $1', 'v'",
        "the escaped quote does not end the string"
    );
    // A non-ASCII identifier byte still ends no name: `é$2` is not a parameter.
    assert_eq!(
        crate::bridge::count_params("SELECT $1 AS é$2").unwrap(),
        1,
        "é makes `$2` part of the name"
    );
    // And a `$tag$` opener inside a name is not a dollar quote.
    assert_eq!(
        crate::bridge::count_params("SELECT 1 AS col$tag$, $1").unwrap(),
        1,
        "`col$tag$` is a name, so the real parameter still counts"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT 1 AS col$tag$, $1", &[Some("v".into())]),
        "SELECT 1 AS col$tag$, 'v'",
        "the real parameter still binds"
    );
}

/// A write against a virtual catalog relation is refused, not translated as
/// user SQL.
#[test]
fn direct_catalog_dml_is_unsupported() {
    use crate::bridge::CatalogStatement;
    for sql in [
        "DELETE FROM pg_catalog.pg_type",
        "UPDATE pg_catalog.pg_type SET typname = 'x'",
        "INSERT INTO information_schema.tables VALUES ('a')",
        "DELETE FROM pg_catalog.pg_attribute WHERE attname = 'id'",
    ] {
        assert!(
            matches!(
                catalog::catalog_statement(sql, false),
                CatalogStatement::Unsupported
            ),
            "{sql} is a catalog write, not ordinary SQL"
        );
    }
    assert!(matches!(
        catalog::catalog_statement("DELETE FROM users WHERE id = 1", false),
        CatalogStatement::Ordinary
    ));
    // A batch is no hiding place for one: it is refused, not routed whole.
    assert!(matches!(
        catalog::catalog_statement("DELETE FROM pg_catalog.pg_type; SELECT 1", false),
        CatalogStatement::Unsupported
    ));
    assert!(matches!(
        catalog::catalog_statement("SELECT 1; SELECT 2", false),
        CatalogStatement::Ordinary
    ));
}

/// A list predicate binds each element with the column's type.
#[test]
#[mantra_macros::req_test("defra.pg_compat.parameters")]
fn an_in_list_takes_the_column_type() {
    let types: FieldTypeMap = [
        ("active".to_string(), ScalarKind::Bool),
        ("name".to_string(), ScalarKind::String),
    ]
    .into_iter()
    .collect();
    let bound = crate::bridge::substitute_params(
        "SELECT * FROM users WHERE active IN ($1)",
        &[Some("true".into())],
    );
    let SqlStatement::Query(translated) =
        crate::bridge::sql_to_graphql_typed(&bound, Some(&types)).expect("an IN translates")
    else {
        panic!("a SELECT is a query");
    };
    assert!(
        translated.contains("active: {_in: [true]}"),
        "a Boolean list stays Boolean: {translated}"
    );
    let bound = crate::bridge::substitute_params(
        "SELECT * FROM users WHERE active BETWEEN $1 AND $1",
        &[Some("true".into())],
    );
    let SqlStatement::Query(translated) =
        crate::bridge::sql_to_graphql_typed(&bound, Some(&types)).expect("a BETWEEN translates")
    else {
        panic!("a SELECT is a query");
    };
    assert!(
        !translated.contains("\"true\""),
        "a Boolean range stays Boolean: {translated}"
    );
}

/// A dollar sign inside a name continues it, and a tag may be any identifier.
#[test]
fn dollars_in_names_and_tags() {
    assert_eq!(
        crate::bridge::count_params("SELECT $1 AS col$$2").unwrap(),
        1,
        "`col$$2` is one identifier"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT $1 AS col$$2", &[Some("v".into())]),
        "SELECT 'v' AS col$$2",
        "only the real parameter binds"
    );
    assert_eq!(
        crate::bridge::count_params("SELECT $é$ $1 $é$, $1").unwrap(),
        1,
        "a Unicode tag opens a dollar-quoted body"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT $é$ $1 $é$, $1", &[Some("v".into())]),
        "SELECT $é$ $1 $é$, 'v'",
        "the placeholder inside the body is text"
    );
}

/// A database-qualified catalog relation names the catalog, so a batch that
/// writes one is refused rather than routed as ordinary SQL.
#[test]
fn a_qualified_catalog_relation_is_still_the_catalog() {
    assert!(matches!(
        catalog::catalog_statement("SELECT 1; SELECT oid FROM db.pg_catalog.pg_type", false),
        CatalogStatement::Unsupported
    ));
}

/// A name resolves once, and a name the statement did not reference is never
/// executed: quoted names are literal, and qualifiers match exactly.
#[test]
fn a_quoted_name_does_not_bind_an_unquoted_column() {
    assert_eq!(
        catalog::catalog_plan("SELECT \"OID\" FROM pg_catalog.pg_type"),
        None,
        "`\"OID\"` is not the column `oid`"
    );
    assert!(
        catalog::catalog_plan("SELECT OID FROM pg_catalog.pg_type").is_some(),
        "an unquoted name folds to the column"
    );
    // An unquoted qualifier folds, so `T` is the alias `t`.
    assert!(
        catalog::catalog_plan("SELECT T.oid FROM pg_catalog.pg_type t").is_some(),
        "an unquoted qualifier folds"
    );
    assert_eq!(
        catalog::catalog_plan("SELECT \"T\".oid FROM pg_catalog.pg_type t"),
        None,
        "`\"T\"` is not the alias `t`"
    );
    // A quoted relation name is a different relation. The control plans, so
    // only the spelling differs.
    let control = "select y.oid, y.typarray from pg_catalog.pg_type x \
         left join pg_catalog.pg_type y on y.oid = x.typelem \
         where x.typcategory = 'A' \
         group by y.oid, y.typarray order by y.oid";
    assert!(
        catalog::catalog_plan(control).is_some(),
        "the control is the bootstrap"
    );
    assert_eq!(
        catalog::catalog_plan(
            &control.replace("join pg_catalog.pg_type", "join pg_catalog.\"PG_TYPE\"")
        ),
        None,
        "`\"PG_TYPE\"` is not `pg_type`"
    );
}

/// An unqualified sort key that both bootstrap inputs have, and that no output
/// aliases, is ambiguous rather than the right side's by default.
#[test]
fn an_ambiguous_bootstrap_sort_key_is_refused() {
    assert_eq!(
        catalog::catalog_plan(
            "select y.oid AS element_oid, y.typarray \
             from pg_catalog.pg_type x \
             left join pg_catalog.pg_type y on y.oid = x.typelem \
             where x.typcategory = 'A' \
             group by y.oid, y.typarray order by oid"
        ),
        None,
        "both inputs have `oid`, and neither output is named it"
    );
}

/// Binding a negative number to a text column quotes the whole value.
#[test]
fn a_negative_text_operand_is_quoted_whole() {
    let types: FieldTypeMap = [("name".to_string(), ScalarKind::String)]
        .into_iter()
        .collect();
    let bound = crate::bridge::substitute_params(
        "SELECT * FROM users WHERE name = $1",
        &[Some("-7".into())],
    );
    let translated = crate::bridge::sql_to_graphql_typed(&bound, Some(&types))
        .expect("a text filter translates");
    let SqlStatement::Query(translated) = translated else {
        panic!("a SELECT is a query");
    };
    assert!(
        translated.contains("name: {_eq: \"-7\"}"),
        "the sign belongs inside the quotes: {translated}"
    );
}

/// An unqualified operand both join inputs own is ambiguous, so it is refused
/// rather than silently bound to one side.
#[test]
fn join_operands_require_one_visible_owner() {
    // The passing control, then one clause changed per case.
    let control = "select b.oid, b.typarray from pg_catalog.pg_type a \
         left join pg_catalog.pg_type b on b.oid = a.typelem \
         where a.typcategory = 'A' \
         group by b.oid, b.typarray order by b.oid";
    assert!(
        catalog::catalog_plan(control).is_some(),
        "the control is the bootstrap"
    );
    let reordered = control.replace("group by b.oid, b.typarray", "group by b.typarray, b.oid");
    assert_eq!(
        catalog::catalog_plan(&reordered),
        catalog::catalog_plan(control)
    );
    let duplicate = control.replace("group by b.oid, b.typarray", "group by b.oid, b.oid");
    assert!(catalog::catalog_plan(&duplicate).is_none());
    for (label, sql) in [
        (
            "an unqualified category both inputs own",
            "select b.oid, b.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             where typcategory = 'A' \
             group by b.oid, b.typarray order by b.oid",
        ),
        (
            "an unqualified ON operand both inputs own",
            "select b.oid, b.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on oid = a.typelem \
             where a.typcategory = 'A' \
             group by b.oid, b.typarray order by b.oid",
        ),
        (
            "the wrong side's typarray",
            "select b.oid, a.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             where a.typcategory = 'A' \
             group by b.oid, a.typarray order by b.oid",
        ),
        (
            "a sort key that is not a grouping key",
            "select b.oid, b.typarray from pg_catalog.pg_type a \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             where a.typcategory = 'A' \
             group by b.oid, b.typarray order by a.typelem",
        ),
    ] {
        assert_eq!(catalog::catalog_plan(sql), None, "{label} is refused");
    }
}

/// A negative value binds what its quoted spelling binds, in a catalog
/// predicate as elsewhere.
#[test]
fn a_bound_negative_catalog_text_matches_its_literal() {
    let plan = catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE typname = '-7'")
        .expect("a quoted literal binds");
    let bound = catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE typname = -7")
        .expect("its unquoted spelling binds");
    assert_eq!(
        plan.equalities, bound.equalities,
        "the sign is part of the text"
    );
    assert_eq!(
        bound.equalities,
        vec![(
            "pg_type.typname".to_string(),
            crate::bridge::Cell::Text("-7".to_string())
        )]
    );
    // The same through substitution, on a text column and an integer one.
    let substituted = crate::bridge::substitute_params(
        "SELECT typname FROM pg_catalog.pg_type WHERE typname = $1",
        &[Some("-7".into())],
    );
    assert_eq!(
        catalog::catalog_plan(&substituted)
            .expect("the bound text binds")
            .equalities,
        vec![(
            "pg_type.typname".to_string(),
            crate::bridge::Cell::Text("-7".to_string())
        )],
        "a bound text stays text"
    );
    let substituted = crate::bridge::substitute_params(
        "SELECT typname FROM pg_catalog.pg_type LIMIT $1",
        &[Some("-7".into())],
    );
    assert!(
        catalog::catalog_plan(&substituted).is_none(),
        "a negative LIMIT is refused"
    );
}

/// A lone carriage return ends a line comment.
#[test]
fn a_carriage_return_ends_a_parameter_scan_comment() {
    assert_eq!(
        crate::bridge::count_params("SELECT 1 -- comment\r, $1").unwrap(),
        1,
        "the parameter after a CR-terminated comment counts"
    );
    assert_eq!(
        crate::bridge::substitute_params("SELECT 1 -- comment\r, $1", &[Some("v".into())]),
        "SELECT 1 -- comment\r, 'v'",
        "and it binds"
    );
}

/// A table alias's column list renames the columns: a wildcard describes the
/// names the statement gave, not the relation's own.
#[test]
fn a_catalog_column_alias_list_is_not_ignored() {
    assert_eq!(
        catalog::catalog_plan("SELECT * FROM pg_catalog.pg_type AS t(id, name)"),
        None,
        "the alias list renames the columns this plan cannot bind"
    );
}

/// The foreign-key join's operands bind against every visible input too, so an
/// unqualified name both own is refused there as well.
#[test]
fn a_foreign_key_join_requires_one_visible_owner() {
    let control = "SELECT tc.table_name, tc.constraint_name, ccu.table_name AS foreign_table_name \
         FROM information_schema.table_constraints tc \
         JOIN information_schema.constraint_column_usage ccu \
           ON tc.constraint_name = ccu.constraint_name \
         WHERE tc.constraint_type = 'FOREIGN KEY' AND tc.table_schema = 'public'";
    assert!(
        catalog::catalog_plan(control).is_some(),
        "the control is the foreign-key join"
    );
    assert_eq!(
        catalog::catalog_plan(
            "SELECT tc.table_name, tc.constraint_name, ccu.table_name AS foreign_table_name \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.constraint_column_usage ccu \
               ON constraint_name = constraint_name \
             WHERE tc.constraint_type = 'FOREIGN KEY' AND tc.table_schema = 'public'"
        ),
        None,
        "both inputs have `constraint_name`"
    );
}

/// An unaliased bootstrap side is named by its relation, as SQL names it: `a`
/// is the producer's slot prefix, not a name the statement can use.
#[test]
fn an_unaliased_bootstrap_side_has_no_invented_alias() {
    assert_eq!(
        catalog::catalog_plan(
            "select b.oid, b.typarray from pg_catalog.pg_type \
             left join pg_catalog.pg_type b on b.oid = a.typelem \
             where a.typcategory = 'A' group by b.oid, b.typarray order by b.oid"
        ),
        None,
        "`a` is not a name this statement declared"
    );
}

/// A bootstrap projection is resolved against both inputs before its side is
/// checked, so an unqualified column both own is refused.
#[test]
fn a_bootstrap_projection_requires_its_side() {
    let control = "select b.oid, b.typarray from pg_catalog.pg_type a \
         left join pg_catalog.pg_type b on b.oid = a.typelem \
         where a.typcategory = 'A' \
         group by b.oid, b.typarray order by b.oid";
    assert!(
        catalog::catalog_plan(control).is_some(),
        "the control plans"
    );
    let unqualified = control.replacen("select b.oid", "select oid", 1);
    assert_eq!(
        catalog::catalog_plan(&unqualified),
        None,
        "both inputs own `oid`"
    );
}

/// Describe and Execute name one projection for a prepared bootstrap.
#[test]
fn prepared_array_category_describes_the_executed_projection() {
    let raw = "select b.oid AS ElementOID, b.typarray \
         from pg_catalog.pg_type a \
         left join pg_catalog.pg_type b on b.oid = a.typelem \
         where a.typcategory = $1 \
         group by b.oid, b.typarray order by b.oid";
    let described: Vec<String> = crate::encode::describe_system_catalog(raw)
        .into_iter()
        .map(|field| field.name().to_string())
        .collect();
    assert_eq!(
        described,
        vec!["elementoid", "typarray"],
        "the shape's names"
    );
    let bound = crate::bridge::substitute_params(raw, &[Some("A".into())]);
    let plan = catalog::catalog_plan(&bound).expect("the bound plan");
    let projected: Vec<String> = plan.projection.iter().map(|o| o.output.clone()).collect();
    assert_eq!(projected, described, "Execute names what Describe said");
    let other = crate::bridge::substitute_params(raw, &[Some("B".into())]);
    assert_eq!(
        catalog::catalog_plan(&other),
        None,
        "a non-`A` category is refused"
    );
}

/// A prepared PK probe describes the projection its bound Execute emits, and a
/// different table is still refused.
#[test]
fn prepared_repeated_regclass_describes_the_bound_projection() {
    let raw = "SELECT a.attname AS KeyName FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indisprimary AND i.indrelid = $1::regclass \
         AND i.indrelid = 'todo'::regclass";
    let described: Vec<String> = crate::encode::describe_system_catalog(raw)
        .into_iter()
        .map(|field| field.name().to_string())
        .collect();
    assert_eq!(described, vec!["keyname"], "the shape's name");
    // Placeholder first: Describe names the projection, and the unbound text
    // is a shape only.
    assert_eq!(
        catalog::catalog_plan(raw),
        None,
        "the unbound text has no executable plan"
    );
    let bound = crate::bridge::substitute_params(raw, &[Some("todo".into())]);
    let plan = catalog::catalog_plan(&bound).expect("the bound probe");
    assert_eq!(
        plan.projection
            .iter()
            .map(|output| output.output.clone())
            .collect::<Vec<_>>(),
        described,
        "Execute names what Describe said"
    );
    // The order of the two `regclass` operands does not change the answer.
    let literal_first = "SELECT a.attname AS KeyName FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indisprimary AND i.indrelid = 'todo'::regclass \
         AND i.indrelid = $1::regclass";
    if literal_first != raw {
        let described: Vec<String> = crate::encode::describe_system_catalog(literal_first)
            .into_iter()
            .map(|field| field.name().to_string())
            .collect();
        assert_eq!(
            described,
            vec!["keyname"],
            "either order describes the name"
        );
        assert_eq!(
            catalog::catalog_plan(literal_first),
            None,
            "the unbound text has no executable plan"
        );
        let bound = crate::bridge::substitute_params(literal_first, &[Some("todo".into())]);
        assert!(
            catalog::catalog_plan(&bound).is_some(),
            "the bound text plans"
        );
    }
    // An empty bound table names nothing, so it is not executable — with no
    // literal alongside it to name the table instead.
    let only_placeholder = "SELECT a.attname AS KeyName FROM pg_catalog.pg_index i \
         JOIN pg_catalog.pg_attribute a \
           ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
         WHERE i.indisprimary AND i.indrelid = $1::regclass";
    let empty = crate::bridge::substitute_params(only_placeholder, &[Some(String::new())]);
    assert_eq!(
        catalog::catalog_plan(&empty),
        None,
        "an empty table is refused"
    );
    // Two different bound tables are two proposals: refused.
    let other = crate::bridge::substitute_params(
        &format!("{raw} AND i.indrelid = $2::regclass"),
        &[Some("todo".into()), Some("other".into())],
    );
    assert_eq!(
        catalog::catalog_plan(&other),
        None,
        "conflicting bound tables are refused"
    );
}

/// A bound text that merely parses as a float in Rust is still SQL text.
#[test]
fn prepared_nan_catalog_text_matches_its_literal() {
    let quoted =
        catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE typname = 'NaN'")
            .expect("a quoted literal binds");
    let bound = crate::bridge::substitute_params(
        "SELECT typname FROM pg_catalog.pg_type WHERE typname = $1",
        &[Some("NaN".into())],
    );
    let bound = catalog::catalog_plan(&bound).expect("the bound text binds");
    assert_eq!(quoted.equalities, bound.equalities, "`NaN` is text");
    assert_eq!(
        bound.equalities,
        vec![(
            "pg_type.typname".to_string(),
            crate::bridge::Cell::Text("NaN".to_string())
        )]
    );
    // An incomplete exponent is text, not a number.
    for text in ["1e", "1e+", "1e-"] {
        let substituted = crate::bridge::substitute_params(
            "SELECT typname FROM pg_catalog.pg_type WHERE typname = $1",
            &[Some(text.to_string())],
        );
        assert!(
            substituted.contains(&format!("'{text}'")),
            "`{text}` is quoted text: {substituted}"
        );
    }
    // A complete one stays numeric.
    let numeric = crate::bridge::substitute_params(
        "SELECT typname FROM pg_catalog.pg_type WHERE typname = $1",
        &[Some("1e-2".to_string())],
    );
    assert!(numeric.contains("= 1e-2"), "`1e-2` is a number: {numeric}");
}

/// A plus-prefixed bound text binds what its quoted spelling binds.
#[test]
fn prepared_plus_prefixed_catalog_text_matches_its_literal() {
    let quoted =
        catalog::catalog_plan("SELECT typname FROM pg_catalog.pg_type WHERE typname = '+7'")
            .expect("a quoted literal binds");
    let bound = crate::bridge::substitute_params(
        "SELECT typname FROM pg_catalog.pg_type WHERE typname = $1",
        &[Some("+7".into())],
    );
    let bound = catalog::catalog_plan(&bound).expect("the bound text binds");
    assert_eq!(quoted.equalities, bound.equalities, "the sign is text");
    assert_eq!(
        bound.equalities,
        vec![(
            "pg_type.typname".to_string(),
            crate::bridge::Cell::Text("+7".to_string())
        )]
    );
}

/// A table and its columns are named by GraphQL names: the definition is
/// written as SDL, so any other name would be read as more SDL.
#[test]
fn a_created_table_and_its_columns_are_named_by_graphql_names() {
    let sdl = |sql: &str| match sql_to_graphql(sql)? {
        SqlStatement::CreateTable {
            table_name,
            body,
            indexes,
            ..
        } => Ok(create_table_sdl(&table_name, &body, &indexes)),
        other => panic!("{other:?}"),
    };

    let created = sdl(r#"CREATE TABLE notes (title TEXT, "body_2" TEXT)"#).unwrap();
    assert_eq!(query::parse_sdl(&created).unwrap().len(), 1);

    for (sql, name) in [
        (
            r#"CREATE TABLE notes ("title: String } type Other { body" TEXT)"#,
            "title: String } type Other { body",
        ),
        (
            r#"CREATE TABLE "notes { a: Int } type Other" (title TEXT)"#,
            "notes { a: Int } type Other",
        ),
        (r#"CREATE TABLE notes ("1st" TEXT)"#, "1st"),
    ] {
        match sdl(sql) {
            Err(PgCompatError::UnsupportedSql(message)) => {
                assert_eq!(message, schema::name_refusal(name), "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
}

/// What a `CREATE TABLE` declares is what its collection is defined with:
/// required columns, literal defaults, and keys as indexes under the names
/// PostgreSQL gives them.
#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_created_table_carries_its_rules() {
    let SqlStatement::CreateTable {
        table_name,
        body,
        indexes,
        ..
    } = sql_to_graphql(
        "CREATE TABLE T (id INTEGER, email TEXT UNIQUE NOT NULL DEFAULT 'a', \
         n INTEGER DEFAULT -3, ok BOOLEAN DEFAULT TRUE, note TEXT DEFAULT NULL, \
         CONSTRAINT keyed PRIMARY KEY (id), UNIQUE (n, email), CONSTRAINT mine UNIQUE (note))",
    )
    .unwrap()
    else {
        panic!("not a CREATE TABLE")
    };
    let sdl = create_table_sdl(&table_name, &body, &indexes);
    let table = query::parse_sdl(&sdl).unwrap().remove(0);
    let field = |name: &str| table.fields.iter().find(|f| f.name == name).unwrap();
    for (name, nillable) in [
        ("id", false),
        ("email", false),
        ("n", true),
        ("ok", true),
        ("note", true),
    ] {
        assert_eq!(field(name).kind.is_nillable(), nillable, "{name}");
    }
    assert_eq!(field("email").default_value, Some(serde_json::json!("a")));
    assert_eq!(field("n").default_value, Some(serde_json::json!(-3)));
    assert_eq!(field("ok").default_value, Some(serde_json::json!(true)));
    assert_eq!(field("note").default_value, None);

    let keys: Vec<(String, Vec<String>, bool)> = table
        .indexes
        .iter()
        .map(|index| {
            (
                index.name.clone(),
                index.fields.iter().map(|f| f.name.clone()).collect(),
                index.unique,
            )
        })
        .collect();
    let key = |name: &str, columns: &[&str]| {
        (
            name.to_owned(),
            columns.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>(),
            true,
        )
    };
    for expected in [
        key("T_pkey", &["id"]),
        key("T_email_key", &["email"]),
        key("T_n_email_key", &["n", "email"]),
        key("mine", &["note"]),
    ] {
        assert!(keys.contains(&expected), "{expected:?} is not in {keys:?}");
    }
    assert_eq!(keys.len(), 4);
    assert_eq!(indexes.len(), 4);
}

/// A default is the value it says: a cast converts the literal as the cast
/// does, a sign is applied twice when it is written twice, and a number that
/// ends in a point is the number.
#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_cast_default_is_the_value_the_cast_gives() {
    let SqlStatement::CreateTable {
        table_name,
        body,
        indexes,
        ..
    } = sql_to_graphql(
        "CREATE TABLE T (id INTEGER, a INTEGER DEFAULT 1., b TEXT DEFAULT -(-1), \
         c INTEGER DEFAULT -(-3), d TEXT DEFAULT ' 007 '::INTEGER, e TEXT DEFAULT 't'::BOOLEAN, \
         f TEXT DEFAULT '2024-01-02'::DATE, g DOUBLE PRECISION DEFAULT -(-1.5), \
         h TEXT DEFAULT 1.5::TEXT)",
    )
    .unwrap()
    else {
        panic!("not a CREATE TABLE")
    };
    let table = query::parse_sdl(&create_table_sdl(&table_name, &body, &indexes))
        .unwrap()
        .remove(0);
    let default = |name: &str| {
        table
            .fields
            .iter()
            .find(|f| f.name == name)
            .unwrap()
            .default_value
            .clone()
    };
    for (name, expected) in [
        ("a", serde_json::json!(1)),
        ("b", serde_json::json!("1")),
        ("c", serde_json::json!(3)),
        ("d", serde_json::json!("7")),
        ("e", serde_json::json!("true")),
        ("f", serde_json::json!("2024-01-02T00:00:00Z")),
        ("g", serde_json::json!(1.5)),
        ("h", serde_json::json!("1.5")),
    ] {
        assert_eq!(default(name), Some(expected), "{name}");
    }
}

/// A syntax error stays one when the statement also says what the interface
/// refuses elsewhere: `NOT DEFERRABLE` is accepted, and `inherits` is a name.
#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_syntax_error_is_not_taken_for_a_refused_clause() {
    for sql in [
        "CREATE TABLE T (a INTEGER UNIQUE NOT DEFERRABLE, )",
        "CREATE TABLE T (inherits INTEGER, )",
        "ALTER TABLE T ADD COLUMN inherits INTEGER,",
    ] {
        assert!(
            matches!(sql_to_graphql(sql), Err(PgCompatError::SqlParse(_))),
            "{sql}"
        );
    }
}

/// A rule the interface cannot apply fails the statement with a refusal that
/// names it, and a key over a column the table lacks, or a second primary
/// key, is the error PostgreSQL gives.
#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn a_table_rule_that_cannot_be_applied_is_refused() {
    for (sql, expected) in [
        ("CREATE TABLE T (a INTEGER CHECK (a > 0))", "CHECK"),
        ("CREATE TABLE T (a INTEGER, CHECK (a > 0))", "CHECK"),
        ("CREATE TABLE T (a SERIAL)", "SERIAL columns"),
        ("CREATE TABLE T (a BIGSERIAL PRIMARY KEY)", "SERIAL columns"),
        (
            "CREATE TABLE T (a INTEGER GENERATED ALWAYS AS IDENTITY)",
            "GENERATED and IDENTITY columns",
        ),
        (
            "CREATE TABLE T (a TEXT DEFAULT now())",
            "DEFAULT now() is not a literal: only a literal that fits the column is supported over the Postgres wire protocol",
        ),
        (
            "CREATE TABLE T (a INTEGER DEFAULT 'x')",
            "DEFAULT 'x' does not fit a column of type Int",
        ),
        ("CREATE TABLE T (a INTEGER DEFAULT 1 + 1)", "DEFAULT 1 + 1 is not a literal"),
        (
            "CREATE TABLE T (a TIMESTAMP DEFAULT 'UTC_NOW')",
            "does not fit a column of type DateTime",
        ),
        ("CREATE TABLE T (a TIMESTAMP DEFAULT 'soon')", "does not fit a column of type DateTime"),
        ("CREATE TABLE T (a JSON DEFAULT '{bad')", "does not fit a column of type JSON"),
        (
            "CREATE TABLE T (a TEXT DEFAULT 2.5::INTEGER)",
            "does not fit the type INTEGER it is cast to",
        ),
        (
            "CREATE TABLE T (a TEXT DEFAULT 'x'::UUID)",
            "casts to UUID, which it cannot check",
        ),
        ("CREATE TABLE T (a INTEGER DEFAULT 1 DEFAULT 2)", "more than one DEFAULT"),
        (
            "CREATE TABLE T (a INTEGER PRIMARY KEY PRIMARY KEY)",
            "more than one PRIMARY KEY",
        ),
        ("CREATE TABLE T (a INTEGER NOT NULL NULL)", "conflicting NULL and NOT NULL"),
        ("CREATE TABLE T (a TEXT UNIQUE NULLS NOT DISTINCT)", "UNIQUE NULLS NOT DISTINCT"),
        (
            "CREATE TABLE T (a INTEGER, UNIQUE (a) DEFERRABLE)",
            "a deferrable constraint",
        ),
        (
            "CREATE TABLE T (a INTEGER UNIQUE INITIALLY DEFERRED)",
            "a deferrable constraint",
        ),
        ("CREATE TABLE T (a INTEGER) INHERITS (U)", "INHERITS"),
        ("CREATE TABLE T (a INTEGER) PARTITION BY RANGE (a)", "PARTITION BY"),
        ("CREATE TABLE T (a TEXT COLLATE \"en_US\")", "the collation \"en_US\""),
        ("CREATE TABLE T (a INTEGER[])", "array column types"),
        ("CREATE TABLE T (a INTEGER UNIQUE NOT ENFORCED)", "NOT ENFORCED"),
        ("CREATE TABLE T (a INTEGER) ON COMMIT DROP", "ON COMMIT"),
        ("CREATE TABLE T (a TEXT COLLATE other.\"C\")", "the collation other.\"C\""),
        ("CREATE TABLE T (a INTEGER UNIQUE UNIQUE)", "more than one UNIQUE"),
        (
            "CREATE TABLE T (a INTEGER REFERENCES U (id) REFERENCES V (id))",
            "more than one REFERENCES",
        ),
        ("ALTER TABLE T ADD COLUMN a INTEGER UNIQUE UNIQUE", "more than one UNIQUE"),
        ("ALTER TABLE T ADD COLUMN a TEXT COLLATE other.\"C\"", "the collation other.\"C\""),
        ("CREATE TABLE other.T (a INTEGER)", "the schema \"other\""),
        ("CREATE INDEX i ON other.T (a)", "the schema \"other\""),
        ("ALTER TABLE other.T ADD COLUMN b TEXT", "the schema \"other\""),
        ("DROP TABLE other.T", "the schema \"other\""),
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::NotSupported(message)) => {
                assert!(message.contains(expected), "{sql}: {message}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
    assert!(matches!(
        sql_to_graphql("CREATE TABLE T (a INTEGER PRIMARY KEY, b INTEGER, PRIMARY KEY (b))"),
        Err(PgCompatError::MultiplePrimaryKeys(table)) if table == "T"
    ));
    assert!(matches!(
        sql_to_graphql("CREATE TABLE T (a INTEGER, UNIQUE (b))"),
        Err(PgCompatError::UndefinedColumn(column)) if column == "b"
    ));
}

/// Index, drop and alter statements are translated into the changes they
/// make, or refused whole.
#[test]
#[mantra_macros::req_test("defra.pg_compat.schema_changes")]
fn a_schema_change_is_translated_or_refused() {
    let SqlStatement::CreateIndex {
        table_name,
        index,
        if_not_exists,
    } = sql_to_graphql("CREATE UNIQUE INDEX ON T (a, b DESC)").unwrap()
    else {
        panic!("not a CREATE INDEX")
    };
    assert_eq!((table_name.as_str(), if_not_exists), ("T", false));
    assert_eq!(index.name, IndexName::Derived("T_a_b_idx".into()));
    assert!(index.unique);
    assert_eq!(
        index
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.descending))
            .collect::<Vec<_>>(),
        [("a", false), ("b", true)]
    );

    let SqlStatement::CreateIndex {
        index,
        if_not_exists,
        ..
    } = sql_to_graphql("CREATE INDEX IF NOT EXISTS named ON T (a)").unwrap()
    else {
        panic!("not a CREATE INDEX")
    };
    assert_eq!(
        (index.name.text(), index.unique, if_not_exists),
        ("named", false, true)
    );

    let SqlStatement::DropIndex { names, if_exists } =
        sql_to_graphql("DROP INDEX IF EXISTS one, two").unwrap()
    else {
        panic!("not a DROP INDEX")
    };
    assert_eq!((names, if_exists), (vec!["one".into(), "two".into()], true));
    let SqlStatement::DropTable {
        names,
        if_exists,
        cascade,
    } = sql_to_graphql("DROP TABLE a, b CASCADE").unwrap()
    else {
        panic!("not a DROP TABLE")
    };
    assert_eq!(
        (names, if_exists, cascade),
        (vec!["a".into(), "b".into()], false, true)
    );

    let SqlStatement::AlterTable { steps, .. } = sql_to_graphql(
        "ALTER TABLE T ADD COLUMN IF NOT EXISTS c TEXT UNIQUE, ADD CONSTRAINT u UNIQUE (c)",
    )
    .unwrap() else {
        panic!("not an ALTER TABLE")
    };
    assert_eq!(steps.len(), 2);
    match &steps[0] {
        AlterStep::AddColumn {
            name,
            if_not_exists,
            unique,
            ..
        } => {
            assert_eq!((name.as_str(), *if_not_exists), ("c", true));
            assert_eq!(
                unique.as_ref().unwrap().name,
                IndexName::Derived("T_c_key".into())
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(
        matches!(&steps[1], AlterStep::AddUnique(index) if index.name == IndexName::Given("u".into()))
    );

    // One refused operation refuses the statement.
    for sql in [
        "CREATE INDEX ON T (lower(a))",
        "CREATE INDEX ON T (a) WHERE a > 1",
        "CREATE INDEX ON T USING gin (a)",
        "DROP VIEW v",
        "ALTER TABLE T DROP COLUMN a",
        "ALTER TABLE T ADD COLUMN c TEXT, DROP COLUMN a",
        "ALTER TABLE T ADD COLUMN c INTEGER NOT NULL",
        "ALTER TABLE T ADD COLUMN c INTEGER DEFAULT 1",
    ] {
        assert!(
            matches!(sql_to_graphql(sql), Err(PgCompatError::NotSupported(_))),
            "{sql}"
        );
    }
}

/// The key of a table is its index named `<table>_pkey`, read in key order,
/// and a table without one has no key.
#[test]
#[mantra_macros::req_test("defra.pg_compat.catalog.definition")]
fn the_primary_key_rows_are_the_key_index_columns() {
    let columns = |indexes: &[schema::IndexDescription]| -> Vec<String> {
        crate::handler::catalog::pk_rows("T", indexes)
            .iter()
            .map(|row| row[0].1.text())
            .collect()
    };
    assert!(columns(&[]).is_empty());
    let mut key = schema::IndexDescription::new("T_pkey")
        .with_field("b", false)
        .with_field("a", true);
    let other = schema::IndexDescription::new("T_other_key").with_field("z", false);
    assert!(
        columns(&[other.clone(), key.clone()]).is_empty(),
        "an index of the key's name that is not unique is no key"
    );
    key.unique = true;
    assert_eq!(columns(&[other, key]), ["b", "a"]);
}

/// A reference's columns and the table it points to are named by GraphQL
/// names, in a `CREATE TABLE` and an `ALTER TABLE`, as is the table an
/// `ALTER TABLE` changes: they are written into the requests a cascade makes.
#[test]
#[mantra_macros::req_test("defra.pg_compat.foreign_key_access")]
fn the_names_of_a_reference_are_graphql_names() {
    for (sql, name) in [
        (
            r#"CREATE TABLE posts (author TEXT REFERENCES "users } x" (name) ON DELETE CASCADE)"#,
            "users } x",
        ),
        (
            r#"CREATE TABLE posts (author TEXT, FOREIGN KEY (author) REFERENCES users ("na me") ON DELETE CASCADE)"#,
            "na me",
        ),
        (
            r#"ALTER TABLE posts ADD FOREIGN KEY ("au thor") REFERENCES users (name) ON DELETE CASCADE"#,
            "au thor",
        ),
        (
            r#"ALTER TABLE "po sts" ADD FOREIGN KEY (author) REFERENCES users (name) ON DELETE CASCADE"#,
            "po sts",
        ),
        (
            r#"CREATE TABLE posts (a TEXT, b TEXT, FOREIGN KEY (a, "x y") REFERENCES users (id, name))"#,
            "x y",
        ),
        (
            r#"CREATE TABLE posts (a TEXT, b TEXT, FOREIGN KEY (a, b) REFERENCES users (id, "x y"))"#,
            "x y",
        ),
        (
            r#"ALTER TABLE posts ADD FOREIGN KEY (a, "x y") REFERENCES users (id, name)"#,
            "x y",
        ),
        (
            r#"ALTER TABLE posts ADD FOREIGN KEY (a, b) REFERENCES users (id, "x y")"#,
            "x y",
        ),
        (
            r#"CREATE TABLE posts (author TEXT, "ti tle" TEXT PRIMARY KEY)"#,
            "ti tle",
        ),
        (
            r#"CREATE TABLE posts (author TEXT, PRIMARY KEY ("ti tle"))"#,
            "ti tle",
        ),
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::UnsupportedSql(message)) => {
                assert_eq!(message, schema::name_refusal(name), "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
    for sql in [
        "ALTER TABLE posts ADD FOREIGN KEY (author) REFERENCES users (name) ON DELETE CASCADE",
        "ALTER TABLE posts ADD FOREIGN KEY (a, b) REFERENCES users (id, name)",
        "CREATE TABLE posts (a TEXT, b TEXT, FOREIGN KEY (a, b) REFERENCES users (id, name))",
    ] {
        assert!(sql_to_graphql(sql).is_ok(), "{sql}");
    }
}

/// Every identifier a SELECT, INSERT, UPDATE or DELETE writes into the
/// GraphQL it becomes is a GraphQL name, wherever the statement puts one.
#[test]
#[mantra_macros::req_test("defra.pg_compat.identifiers")]
fn every_identifier_of_a_statement_is_a_graphql_name() {
    const BAD: &str = "x } other { _docID";
    let statements = [
        "SELECT {b} FROM users",
        "SELECT name AS {b} FROM users",
        "SELECT name FROM {b}",
        "SELECT name FROM users WHERE {b} = 1",
        "SELECT name FROM users WHERE name = 1 AND {b} IN (1, 2)",
        "SELECT name FROM users WHERE users.{b} = 1",
        "SELECT name FROM users ORDER BY {b}",
        "SELECT DISTINCT {b} FROM users",
        "SELECT name FROM users UNION SELECT {b} FROM users",
        "SELECT COUNT({b}) FROM users",
        "SELECT COUNT(*) FROM {b}",
        "SELECT {b}, COUNT(*) FROM users GROUP BY {b}",
        "SELECT {b}, COUNT(*) FROM users GROUP BY name",
        "SELECT COUNT(p.{b}) FROM users u JOIN posts p ON u.name = p.author",
        "SELECT u.name, SUM(p.{b}) FROM users u JOIN posts p ON u.name = p.author GROUP BY u.name",
        "SELECT users.{b} AS n, COUNT(*) FROM users GROUP BY name",
        "SELECT ({b}), COUNT(*) FROM users GROUP BY name",
        "SELECT CAST(({b}) AS TEXT), COUNT(*) FROM users GROUP BY name",
        "SELECT {b}::text, COUNT(*) FROM users GROUP BY name",
        "SELECT {b}, COUNT(*) FROM users GROUP BY name HAVING COUNT(*) > 1",
        "SELECT name, SUM({b}) FROM users GROUP BY name HAVING SUM({b}) > 1",
        "SELECT DISTINCT ON ({b}) name FROM users",
        "SELECT name FROM users GROUP BY {b}",
        "SELECT name FROM users HAVING {b} > 1",
        "SELECT COUNT(*) FROM users HAVING COUNT({b}) > 1",
        "WITH t AS (SELECT {b} FROM users) SELECT name FROM users",
        "SELECT users.name FROM users JOIN {b} ON users.id = {b}.owner",
        "SELECT users.name FROM users JOIN posts ON users.id = posts.{b}",
        "SELECT users.name FROM users JOIN posts ON users.id = {b}",
        "SELECT users.{b} FROM users JOIN posts ON users.id = posts.owner",
        "INSERT INTO {b} (name) VALUES ('a')",
        "INSERT INTO users ({b}) VALUES ('a')",
        "INSERT INTO users (name) VALUES ('a') RETURNING {b}",
        "INSERT INTO users (name) VALUES ('a') ON CONFLICT (name) DO UPDATE SET {b} = 'b'",
        "INSERT INTO users ({b}) VALUES ('a') ON CONFLICT ({b}) DO NOTHING",
        "UPDATE {b} SET name = 'a'",
        "UPDATE users SET {b} = 'a'",
        "UPDATE users SET name = 'a' WHERE {b} = 1",
        "UPDATE users SET name = 'a' RETURNING {b}",
        "DELETE FROM {b}",
        "DELETE FROM users WHERE {b} = 1",
        "DELETE FROM users RETURNING {b}",
    ];
    // The arms of a set operation are translated as the statement runs.
    let translate = |sql: &str| {
        sql_to_graphql(sql).and_then(|statement| match statement {
            SqlStatement::SetOperation {
                left_query,
                right_query,
                ..
            } => set_ops::operands(&left_query, &right_query).map(|_| ()),
            _ => Ok(()),
        })
    };
    for template in statements {
        let sql = template.replace("{b}", &format!("\"{BAD}\""));
        match translate(&sql) {
            Err(PgCompatError::UnsupportedSql(message)) => {
                assert_eq!(message, schema::name_refusal(BAD), "{sql}");
            }
            other => panic!("{sql}: {other:?}"),
        }
        let sql = template.replace("{b}", "name_2");
        assert!(translate(&sql).is_ok(), "{sql}");
    }
    // A `HAVING` aggregate that is not projected is refused for its name,
    // whatever it is refused for otherwise.
    match sql_to_graphql(&format!(
        "SELECT name, COUNT(*) FROM users GROUP BY name HAVING SUM(\"{BAD}\") > 1"
    )) {
        Err(PgCompatError::UnsupportedSql(message)) => {
            assert_eq!(message, schema::name_refusal(BAD));
        }
        other => panic!("{other:?}"),
    }
    // A conflict target outside the column list is refused for its name
    // before it is refused for not being listed.
    let upsert = |target: &str| {
        sql_to_graphql(&format!(
            "INSERT INTO users (name) VALUES ('a') ON CONFLICT ({target}) DO NOTHING"
        ))
    };
    match upsert(&format!("\"{BAD}\"")) {
        Err(PgCompatError::UnsupportedSql(message)) => {
            assert_eq!(message, schema::name_refusal(BAD));
        }
        other => panic!("{other:?}"),
    }
    match upsert("age") {
        Err(PgCompatError::UnsupportedSql(message)) => {
            assert!(
                message.contains("is not in the INSERT column list"),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
    // The label of an aggregate is not written into a request, and a
    // projection that would be dropped from the answer is not accepted.
    for sql in [
        r#"SELECT COUNT(*) AS "total rows" FROM users"#,
        r#"SELECT name AS "user name", COUNT(*) FROM users GROUP BY name"#,
        r#"SELECT CAST(name AS TEXT) AS "user name", COUNT(*) FROM users GROUP BY name ORDER BY "user name""#,
        r#"SELECT name, COUNT(*) AS "total rows" FROM users GROUP BY name"#,
        "SELECT (name), CAST(users.name AS TEXT), COUNT(*) FROM users GROUP BY name",
    ] {
        assert!(sql_to_graphql(sql).is_ok(), "{sql}");
    }
    for sql in [
        "SELECT UPPER(name), COUNT(*) FROM users GROUP BY name",
        "SELECT 1, COUNT(*) FROM users GROUP BY name",
        "SELECT *, COUNT(*) FROM users GROUP BY name",
        "SELECT COUNT(*), name || 'x' FROM users GROUP BY name",
    ] {
        match sql_to_graphql(sql) {
            Err(PgCompatError::UnsupportedSql(message)) => {
                assert!(
                    message.starts_with("unsupported SELECT"),
                    "{sql}: {message}"
                );
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
    // A RETURNING item that is not a column is not written into a request.
    for item in ["name AS n", "name || 'x'", "users.name"] {
        let sql = format!("DELETE FROM users RETURNING {item}");
        match translate(&sql) {
            Err(PgCompatError::UnsupportedSql(message)) => {
                assert!(
                    message.starts_with("unsupported RETURNING item"),
                    "{sql}: {message}"
                );
            }
            other => panic!("{sql}: {other:?}"),
        }
    }
}

/// Index names are decided in the order the statement lists them: a given name
/// must be free, and a derived one takes the first number after it that is.
#[test]
#[mantra_macros::req_test("defra.pg_compat.table_rules")]
fn index_names_are_resolved_in_order_against_the_taken_names() {
    let spec = |name: IndexName| IndexSpec {
        name,
        columns: Vec::new(),
        unique: true,
    };
    let derived = |base: &str| spec(IndexName::Derived(base.to_owned()));
    let given = |name: &str| spec(IndexName::Given(name.to_owned()));
    let taken = |names: &[&str]| -> RapidHashSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    };
    let names = |indexes: &[IndexSpec]| -> Vec<String> {
        indexes
            .iter()
            .map(|index| index.name.text().to_owned())
            .collect()
    };

    let mut indexes = [derived("T_a_key"), derived("T_a_key"), given("mine")];
    let mut held = taken(&["T", "T_a_key"]);
    resolve_index_names(&mut indexes, &mut held).unwrap();
    assert_eq!(names(&indexes), ["T_a_key1", "T_a_key2", "mine"]);
    assert!(held.contains("mine") && held.contains("T_a_key2"));

    // A given name is taken by the table, an earlier given name, an earlier
    // derived name and a relation that exists; the answer is the name.
    for (indexes, held, name) in [
        (vec![given("T")], taken(&["T"]), "T"),
        (vec![given("k"), given("k")], taken(&["T"]), "k"),
        (
            vec![derived("T_a_key"), given("T_a_key")],
            taken(&["T"]),
            "T_a_key",
        ),
        (vec![given("other")], taken(&["T", "other"]), "other"),
    ] {
        let (mut indexes, mut held) = (indexes, held);
        assert_eq!(
            resolve_index_names(&mut indexes, &mut held),
            Err(name.to_owned())
        );
    }
}
