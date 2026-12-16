use rapidhash::HashMapExt;
use schema::ScalarKind;

use super::*;

#[test]
fn returning_qualifiers_and_aliases_are_graphql_fields() {
    assert_eq!(
        crate::encode::extract_requested_fields("result: status orderid"),
        ["result:status", "orderid"]
    );
    for (returning, selection) in [
        ("Orders.STATUS", "status"),
        ("STATUS AS Result", "result: status"),
        ("Orders.STATUS AS \"Result\"", "Result: status"),
    ] {
        let SqlStatement::Mutation { graphql, .. } = sql_to_graphql(&format!(
            "INSERT INTO Orders (STATUS) VALUES ('new') RETURNING {returning}"
        ))
        .unwrap() else {
            panic!("expected mutation")
        };
        assert!(
            graphql.ends_with(&format!("{{ {selection} }} }}")),
            "{graphql}"
        );
    }
}

#[test]
fn folded_ddl_fields_match_primary_keys() {
    let SqlStatement::CreateTable {
        sdl,
        primary_key_columns,
        ..
    } = sql_to_graphql("CREATE TABLE Orders (OrderID TEXT PRIMARY KEY)").unwrap()
    else {
        panic!("expected table definition")
    };
    assert_eq!(primary_key_columns, ["orderid"]);
    assert!(sdl.contains("orderid: String"), "{sdl}");
}

#[test]
fn synthetic_alias_description_matches_its_result() {
    let fields = crate::encode::describe_synthetic_query("SELECT 1 AS Foo, 2 AS \"Bar\"");
    assert_eq!(fields[0].name(), "foo");
    assert_eq!(fields[1].name(), "Bar");
}

#[test]
fn folded_upsert_keeps_its_key_filter() {
    let SqlStatement::Upsert { check_graphql, update_graphql, insert_graphql, .. } =
        sql_to_graphql("INSERT INTO Orders (ID, STATUS) VALUES ('one', 'new') ON CONFLICT (Id) DO UPDATE SET STATUS = 'new'").unwrap()
    else { panic!("expected upsert") };
    assert!(
        check_graphql.contains("filter: {id: {_eq: \"one\"}}"),
        "{check_graphql}"
    );
    assert!(
        update_graphql.contains("filter: {id: {_eq: \"one\"}}"),
        "{update_graphql}"
    );
    assert!(insert_graphql.contains("id: \"one\""), "{insert_graphql}");
}

// ── SELECT tests ──

#[test]
fn simple_select_all() {
    let stmt = sql_to_graphql("SELECT name, age FROM User").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { user { name age } }".into())
    );
}

#[test]
fn select_with_where() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE age > 25").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { user(filter: {age: {_gt: 25}}) { name } }".into())
    );
}

#[test]
fn select_with_order() {
    let stmt = sql_to_graphql("SELECT name FROM User ORDER BY name").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { user(order: {name: ASC}) { name } }".into())
    );
}

#[test]
fn select_with_limit_offset() {
    let stmt = sql_to_graphql("SELECT name FROM User LIMIT 10 OFFSET 5").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { user(limit: 10, offset: 5) { name } }".into())
    );
}

#[test]
fn select_with_string_where() {
    let stmt = sql_to_graphql("SELECT name FROM User WHERE name = 'Alice'").unwrap();
    assert_eq!(
        stmt,
        SqlStatement::Query("query { user(filter: {name: {_eq: \"Alice\"}}) { name } }".into())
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
            assert_eq!(table_name, "user");
            assert_eq!(mutation_name, "add_user");
            assert_eq!(
                graphql,
                "mutation { add_user(input: {name: \"Alice\", age: 30}) { _docID } }"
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
        SqlStatement::Upsert {
            check_graphql,
            update_graphql,
            ..
        } => {
            assert_eq!(
                check_graphql,
                "query { t(filter: {b: {_eq: \"22\"}, a: {_eq: 11}}) { _docID } }"
            );
            assert_eq!(
                update_graphql,
                "mutation { update_t(filter: {b: {_eq: \"22\"}, a: {_eq: 11}}, input: {c: 33}) { _docID } }"
            );
        }
        _ => panic!("expected Upsert"),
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
            assert_eq!(table_name, "user");
            assert_eq!(mutation_name, "update_user");
            assert_eq!(
                graphql,
                "mutation { update_user(filter: {name: {_eq: \"Alice\"}}, input: {age: 31, name: \"Bob\"}) { _docID } }"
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
                "mutation { update_user(input: {age: 0}) { _docID } }"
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
            assert_eq!(kind, MutationKind::Delete);
            assert_eq!(table_name, "user");
            assert_eq!(mutation_name, "delete_user");
            assert_eq!(
                graphql,
                "mutation { delete_user(filter: {name: {_eq: \"Alice\"}}) { _docID } }"
            );
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn delete_with_docid() {
    let stmt = sql_to_graphql("DELETE FROM User WHERE _docID = 'bae-abc123'").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Delete);
            assert!(graphql.contains("docID: \"bae-abc123\""));
        }
        _ => panic!("expected Mutation"),
    }
}

#[test]
fn delete_without_where() {
    let stmt = sql_to_graphql("DELETE FROM User").unwrap();
    match stmt {
        SqlStatement::Mutation { graphql, kind, .. } => {
            assert_eq!(kind, MutationKind::Delete);
            assert_eq!(graphql, "mutation { delete_user { _docID } }");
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

// ── Parameter substitution tests ──

#[test]
fn substitute_string_param() {
    let sql = "SELECT * FROM Users WHERE name = $1";
    let result = substitute_params(sql, &[Some("Alice".into())]);
    assert_eq!(result, "SELECT * FROM Users WHERE name = 'Alice'");
}

#[test]
fn substitute_numeric_param() {
    let sql = "SELECT * FROM Users WHERE age > $1";
    let result = substitute_params(sql, &[Some("25".into())]);
    assert_eq!(result, "SELECT * FROM Users WHERE age > 25");
}

#[test]
fn substitute_null_param() {
    let sql = "INSERT INTO Users (name) VALUES ($1)";
    let result = substitute_params(sql, &[None]);
    assert_eq!(result, "INSERT INTO Users (name) VALUES (NULL)");
}

#[test]
fn substitute_multiple_params() {
    let sql = "INSERT INTO Users (name, age) VALUES ($1, $2)";
    let result = substitute_params(sql, &[Some("Bob".into()), Some("30".into())]);
    assert_eq!(result, "INSERT INTO Users (name, age) VALUES ('Bob', 30)");
}

#[test]
fn substitute_escapes_quotes() {
    let sql = "SELECT * FROM Users WHERE name = $1";
    let result = substitute_params(sql, &[Some("O'Brien".into())]);
    assert_eq!(result, "SELECT * FROM Users WHERE name = 'O''Brien'");
}

#[test]
fn substitute_no_params() {
    let sql = "SELECT * FROM Users";
    let result = substitute_params(sql, &[]);
    assert_eq!(result, "SELECT * FROM Users");
}

#[test]
fn substitute_boolean_param() {
    let sql = "SELECT * FROM Users WHERE active = $1";
    let result = substitute_params(sql, &[Some("true".into())]);
    assert_eq!(result, "SELECT * FROM Users WHERE active = true");
}

#[test]
fn count_params_basic() {
    assert_eq!(
        count_params("SELECT * FROM Users WHERE name = $1 AND age > $2"),
        2
    );
    assert_eq!(count_params("SELECT * FROM Users"), 0);
    assert_eq!(
        count_params("INSERT INTO t (a, b, c) VALUES ($1, $2, $3)"),
        3
    );
}

#[test]
fn extract_table_from_select() {
    assert_eq!(
        extract_table_from_sql("SELECT name FROM Users WHERE id = 1"),
        Some("users".into())
    );
}

#[test]
fn extract_table_from_insert() {
    assert_eq!(
        extract_table_from_sql("INSERT INTO Users (name) VALUES ('a')"),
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

#[test]
#[mantra_macros::req_test("defra.postgres.aggregate.having")]
fn aggregate_having_preserves_the_parsed_query() {
    for sql in [
        "SELECT COUNT(*) AS x, SUM(age) AS x FROM User HAVING SUM(age) > 1",
        "SELECT COUNT(*) FROM User HAVING COUNT(*) FILTER (WHERE age > 18) = 0",
        "SELECT age AS label, COUNT(*) FROM User GROUP BY age HAVING age > 1",
    ] {
        let SqlStatement::HavingQuery(query) = sql_to_graphql(sql).unwrap() else {
            panic!("expected an expression-preserving HAVING query");
        };
        assert!(query.to_string().contains("HAVING"));
    }
}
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
