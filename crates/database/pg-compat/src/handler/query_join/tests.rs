use bytes::Buf;
use futures::{FutureExt, StreamExt};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::json;

use super::*;
use crate::bridge::join::describe_plan;
use crate::bridge::{sql_to_graphql, SqlStatement};

pub(super) fn plan(sql: &str) -> JoinPlan {
    let SqlStatement::Join(plan) = sql_to_graphql(sql).unwrap() else {
        panic!("expected a join");
    };
    plan
}

pub(super) fn collections() -> [Arc<CollectionVersion>; 2] {
    fn table(name: &str, fields: &[(&str, ScalarKind)]) -> Arc<CollectionVersion> {
        Arc::new(CollectionVersion::new(
            name,
            "version",
            name,
            fields
                .iter()
                .map(|&(field, kind)| {
                    FieldDescription::new(field, field, FieldKind::Scalar(kind), CType::LwwRegister)
                })
                .collect(),
        ))
    }
    use ScalarKind::{
        NillableDateTime, NillableFloat64, NillableInt, NillableJson, NillableString,
    };
    [
        table(
            "Accounts",
            &[
                ("id", NillableInt),
                ("name", NillableString),
                ("amount", NillableInt),
            ],
        ),
        table(
            "Entries",
            &[
                ("owner", NillableInt),
                ("amount", NillableInt),
                ("rate", NillableFloat64),
                ("reading", ScalarKind::NillableFloat32),
                ("at", NillableDateTime),
                ("tags", NillableJson),
                ("name", NillableString),
            ],
        ),
    ]
}

#[test]
fn a_join_binds_the_schema_visible_at_begin() {
    use query::{pooled::PooledExecutor, QueryExecutor, QueryRunner};

    let pool = workers::Pool::start(workers::Config::unplaced(1)).unwrap();
    edge::testing::edge()
        .block_on(async {
            let db = Arc::new(
                db::DB::open_from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap()))
                    .await
                    .unwrap(),
            );
            let ctx = defra_core::RequestContext::ambient();
            db.add_collection(&ctx, "type Users { name: String }")
                .await
                .unwrap();
            let provider = db::DbCollectionProvider::new_arc(db.clone());
            let runner = Arc::new(QueryRunner::with_arc_registry_and_provider(
                db::AutoCommitFetcher::new(db.clone()),
                provider.clone(),
                Arc::new(db::DbTransactionRegistry::new(db.clone())),
            ));
            // The node exposes the runner through its worker pool. Both
            // Describe and Execute must bind using that transaction's catalog.
            let executor = Arc::new(PooledExecutor::new(runner, pool.clone()));
            let handler = DefraQueryHandler::new(executor.clone(), provider, None);
            let handle = executor.begin_txn(false).await.unwrap();
            let txn = Some(handle.as_str());
            let sql = r#"SELECT u.name FROM Users u JOIN Users v ON u."_docID" = v."_docID""#;
            let before = handler.describe_join(plan(sql), txn, None).await.unwrap();
            db.delete_collection("Users").await.unwrap();
            db.add_collection(&ctx, "type Users { fullName: String }")
                .await
                .unwrap();

            let after = handler.describe_join(plan(sql), txn, None).await.unwrap();
            assert_eq!(after[0].name(), "name");
            assert_eq!(after[0].datatype(), before[0].datatype());
            let Response::Query(response) =
                handler.handle_join(plan(sql), txn, None).await.unwrap()
            else {
                panic!("expected a join result");
            };
            assert_eq!(response.row_schema()[0].name(), "name");
            executor.discard_txn(&handle).await.unwrap();
            assert!(matches!(
                handler.describe_join(plan(sql), None, None).await,
                Err(PgWireError::UserError(error)) if error.code == "42703"
                    && error.message == "column \"u.name\" does not exist"
            ));
        })
        .unwrap();
    pool.shutdown_blocking().unwrap();
}

#[test]
fn joined_set_operands_are_rejected_on_both_sides() {
    let plain = "SELECT name FROM Accounts";
    let joined = "SELECT a.name FROM Accounts a JOIN Entries e ON a.id = e.owner";
    for (left, right) in [(plain, joined), (joined, plain)] {
        let sql = format!("{left} UNION {right}");
        assert!(matches!(
            describe_plan(&sql),
            Err(crate::error::PgCompatError::UnsupportedSetOperand)
        ));
    }
}

#[test]
fn grouped_join_fetches_qualified_inputs() {
    let plan = plan(
        "SELECT a.name AS account, SUM(e.amount), AVG(rate) AS mean \
         FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.name, e.name",
    );
    let group = GroupedJoin::bind(&plan, &collections()).unwrap();
    let fields = |table| {
        let fields = build_field_list(&plan, table, Some(&group), &[]);
        let mut fields: Vec<_> = fields.split_whitespace().map(str::to_owned).collect();
        fields.sort();
        fields
    };
    assert_eq!(fields(0), ["id", "name"]);
    assert_eq!(fields(1), ["amount", "name", "owner", "rate"]);
}

pub(super) fn decode(response: Response, expected: &[(&str, Type)]) -> Vec<Vec<Option<String>>> {
    let Response::Query(mut query) = response else {
        panic!("expected a query response");
    };
    let schema = query.row_schema();
    assert_eq!(schema.len(), expected.len());
    for (field, (name, ty)) in schema.iter().zip(expected) {
        assert_eq!(field.name(), *name);
        assert_eq!(field.datatype(), ty);
    }
    let mut rows = Vec::new();
    while let Some(row) = query.data_rows().next().now_or_never().unwrap() {
        let mut row = row.unwrap();
        assert_eq!(row.field_count as usize, expected.len());
        let mut values = Vec::new();
        for _ in expected {
            let len = row.data.get_i32();
            values.push(
                (len != -1)
                    .then(|| String::from_utf8(row.data.split_to(len as usize).to_vec()).unwrap()),
            );
        }
        rows.push(values);
    }
    rows
}

#[test]
fn grouped_join_encodes_values_and_nulls() {
    let plan = plan(
        "SELECT SUM(e.amount) AS total, a.name AS account, COUNT(*), COUNT(e.amount) AS present, \
         AVG(e.amount) AS mean, MIN(e.amount) AS low, MAX(e.amount) AS high, SUM(a.amount) AS base \
         FROM Accounts a LEFT JOIN Entries e ON a.id = e.owner GROUP BY a.name",
    );
    let group = GroupedJoin::bind(&plan, &collections()).unwrap();
    let docs = [
        vec![
            json!({"id":1,"name":"alpha","amount":7}),
            json!({"id":2,"name":null,"amount":9}),
            json!({"id":3,"name":"","amount":11}),
            json!({"id":4,"name":"south","amount":12}),
        ],
        vec![
            json!({"owner":1,"amount":10}),
            json!({"owner":1,"amount":21}),
            json!({"owner":1,"amount":null}),
            json!({"owner":3,"amount":null}),
            json!({"owner":4,"amount":17}),
        ],
    ];
    let expected = [
        ("total", Type::INT8),
        ("account", Type::TEXT),
        ("count", Type::INT8),
        ("present", Type::INT8),
        ("mean", Type::FLOAT8),
        ("low", Type::INT8),
        ("high", Type::INT8),
        ("base", Type::INT8),
    ];
    let rows = decode(
        encode_grouped_join_rows(group, &mut JoinWalker::new(&plan, &docs), Budget::DEFAULT)
            .now_or_never()
            .unwrap()
            .unwrap(),
        &expected,
    );
    let text = |s: &str| Some(s.to_owned());
    assert_eq!(
        rows,
        [
            [
                text("31"),
                text("alpha"),
                text("3"),
                text("2"),
                text("15.5"),
                text("10"),
                text("21"),
                text("21")
            ],
            [
                None,
                None,
                text("1"),
                text("0"),
                None,
                None,
                None,
                text("9")
            ],
            [
                None,
                text(""),
                text("1"),
                text("0"),
                None,
                None,
                None,
                text("11")
            ],
            [
                text("17"),
                text("south"),
                text("1"),
                text("1"),
                text("17.0"),
                text("17"),
                text("17"),
                text("12")
            ],
        ]
    );
}

#[test]
fn grouped_join_pages_complete_groups_and_preserves_types() {
    let sql = "SELECT a.id, SUM(e.rate) AS total, MIN(e.name) AS first, MAX(e.name) AS last, \
         COUNT(DISTINCT e.rate) AS rates, MIN(e.amount) AS smallest \
         FROM Accounts a JOIN Entries e ON e.owner = a.id GROUP BY a.id, e.amount LIMIT 1 OFFSET 1";
    let docs = [
        vec![json!({"id":1})],
        vec![
            json!({"owner":1,"amount":0,"rate":1.25,"name":"a"}),
            json!({"owner":1,"amount":9007199254740993_i64,"rate":2.25,"name":"z"}),
            json!({"owner":1,"amount":9007199254740993_i64,"rate":2.25,"name":"b"}),
        ],
    ];
    let expected = [
        ("id", Type::INT8),
        ("total", Type::FLOAT8),
        ("first", Type::TEXT),
        ("last", Type::TEXT),
        ("rates", Type::INT8),
        ("smallest", Type::INT8),
    ];
    let run = |docs: &[Vec<Value>]| {
        let mut query = plan(sql);
        let bound = BoundJoin::bind(&mut query, &collections()).unwrap();
        let Projection::Grouped(group) = bound.projection else {
            panic!("expected a grouped join");
        };
        let mut walker = JoinWalker::new(bound.plan, docs);
        let rows = decode(
            encode_grouped_join_rows(group, &mut walker, Budget::DEFAULT)
                .now_or_never()
                .unwrap()
                .unwrap(),
            &expected,
        );
        assert_eq!(
            walker.visited,
            docs[1].len(),
            "page after grouping every match"
        );
        rows
    };
    assert_eq!(
        run(&docs),
        [["1", "4.5", "b", "z", "1", "9007199254740993"].map(|s| Some(s.to_owned()))]
    );
    assert!(run(&[vec![], vec![]]).is_empty());
}

#[test]
fn grouped_join_separates_both_sides_of_a_self_join() {
    let plan = plan(
        "SELECT child.name AS teammate, parent.name AS lead, SUM(child.amount) AS total \
         FROM Accounts parent JOIN Accounts child ON parent.id = child.id \
         GROUP BY parent.name, child.name",
    );
    let [accounts, _] = collections();
    let group = GroupedJoin::bind(&plan, &[accounts.clone(), accounts]).unwrap();
    let docs = [
        vec![json!({"id":1,"name":"a","amount":7})],
        vec![
            json!({"id":1,"name":"b","amount":2}),
            json!({"id":1,"name":"c","amount":3}),
        ],
    ];
    let rows = decode(
        encode_grouped_join_rows(group, &mut JoinWalker::new(&plan, &docs), Budget::DEFAULT)
            .now_or_never()
            .unwrap()
            .unwrap(),
        &[
            ("teammate", Type::TEXT),
            ("lead", Type::TEXT),
            ("total", Type::INT8),
        ],
    );
    assert_eq!(
        rows,
        [["b", "a", "2"], ["c", "a", "3"]].map(|row| row.map(|s| Some(s.to_owned())))
    );
}

#[test]
fn grouped_join_preserves_integer_precision_and_distinct_values() {
    let plan = plan(
        "SELECT SUM(e.amount) AS total, SUM(DISTINCT e.amount) AS unique_total, \
         MIN(e.amount) AS low, MAX(e.amount) AS high \
         FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.name",
    );
    let group = GroupedJoin::bind(&plan, &collections()).unwrap();
    let docs = [
        vec![json!({"id":1,"name":"a"})],
        vec![
            json!({"owner":1,"amount":9007199254740992_i64}),
            json!({"owner":1,"amount":9007199254740993_i64}),
            json!({"owner":1,"amount":-2}),
            json!({"owner":1,"amount":-2}),
        ],
    ];
    let rows = decode(
        encode_grouped_join_rows(group, &mut JoinWalker::new(&plan, &docs), Budget::DEFAULT)
            .now_or_never()
            .unwrap()
            .unwrap(),
        &[
            ("total", Type::INT8),
            ("unique_total", Type::INT8),
            ("low", Type::INT8),
            ("high", Type::INT8),
        ],
    );
    assert_eq!(
        rows,
        [[
            "18014398509481981",
            "18014398509481983",
            "-2",
            "9007199254740993"
        ]
        .map(|s| Some(s.to_owned()))]
    );
}

fn run(sql: &str, docs: &[Vec<Value>], fields: &[(&str, Type)]) -> Vec<Vec<Option<String>>> {
    let plan = plan(sql);
    let group = GroupedJoin::bind(&plan, &collections()).unwrap();
    let mut walker = JoinWalker::new(&plan, docs);
    let result = encode_grouped_join_rows(group, &mut walker, Budget::DEFAULT)
        .now_or_never()
        .unwrap()
        .unwrap();
    decode(result, fields)
}

#[test]
fn grouped_join_extrema_compare_instants_and_reject_json_at_bind() {
    let docs = [
        vec![json!({"id":1})],
        vec![
            json!({"owner":1,"at":"2020-01-01T00:00:00Z"}),
            json!({"owner":1,"at":"2020-01-01T00:00:00.5Z"}),
        ],
    ];
    assert_eq!(
        run("SELECT MIN(e.at) AS low, MAX(e.at) AS high FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id",
            &docs, &[("low", Type::TIMESTAMPTZ), ("high", Type::TIMESTAMPTZ)]),
        [["2020-01-01T00:00:00Z", "2020-01-01T00:00:00.5Z"].map(|s| Some(s.to_owned()))]
    );
    for func in ["MIN", "MAX"] {
        let plan = plan(&format!("SELECT {func}(e.tags) AS bad FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id"));
        let Err(PgWireError::UserError(err)) = GroupedJoin::bind(&plan, &collections()) else {
            panic!("expected bind failure")
        };
        assert_eq!(err.code, "42883");
        assert_eq!(err.message, "bad requires an orderable column");
    }
}

#[test]
fn grouped_join_limits_key_storage_even_without_distinct() {
    let plan =
        plan("SELECT COUNT(*) FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY e.amount");
    let docs = [
        vec![json!({"id":1})],
        (0..64).map(|n| json!({"owner":1,"amount":n})).collect(),
    ];
    let group = GroupedJoin::bind(&plan, &collections()).unwrap();
    let mut walker = JoinWalker::new(&plan, &docs);
    let Err(PgWireError::UserError(info)) =
        encode_grouped_join_rows(group, &mut walker, Budget(4096))
            .now_or_never()
            .unwrap()
    else {
        panic!("group storage must be bounded independently of DISTINCT");
    };
    assert_eq!(info.code, "54000");
    assert_eq!(info.message, "JOIN working memory limit exceeded");
}

#[test]
fn grouped_real_uses_binary32_before_accumulating() {
    let docs = [
        vec![json!({"id":1})],
        vec![json!({"owner":1,"reading":0.1,"rate":0.1})],
    ];
    let rows = run(
        "SELECT SUM(e.reading) AS total, AVG(e.reading) AS mean, SUM(e.rate) AS wide \
         FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id",
        &docs,
        &[
            ("total", Type::FLOAT8),
            ("mean", Type::FLOAT8),
            ("wide", Type::FLOAT8),
        ],
    );
    let widened = f64::from(0.1_f32);
    assert_eq!(rows, [[widened, widened, 0.1].map(|n| Some(n.to_string()))]);
}

#[test]
fn grouped_json_numbers_match_recursively_without_rounding_bigints() {
    let docs = [
        vec![json!({"id":1})],
        vec![
            json!({"owner":1,"tags":{"n":[1,{"x":0}]}}),
            json!({"owner":1,"tags":{"n":[1.0,{"x":-0.0}]}}),
            json!({"owner":1,"tags":{"n":[9007199254740992_i64]}}),
            json!({"owner":1,"tags":{"n":[9007199254740993_i64]}}),
        ],
    ];
    let mut groups = run(
        "SELECT COUNT(*) AS n FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY e.tags",
        &docs,
        &[("n", Type::INT8)],
    );
    groups.sort_unstable();
    assert_eq!(groups, ["1", "1", "2"].map(|n| [Some(n.to_owned())]));
    assert_eq!(
        run("SELECT COUNT(DISTINCT e.tags) AS n FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id",
            &docs, &[("n", Type::INT8)]),
        [[Some("3".to_owned())]]
    );
}

#[test]
fn grouped_join_float_keys_and_mean() {
    let docs = [
        vec![json!({"id":1})],
        vec![
            json!({"owner":1,"rate":0}),
            json!({"owner":1,"rate":-0.0}),
            json!({"owner":1,"rate":0.0}),
        ],
    ];
    assert_eq!(
        run("SELECT COUNT(*) AS n, COUNT(DISTINCT e.rate) AS d FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY e.rate",
            &docs, &[("n",Type::INT8), ("d",Type::INT8)]),
        [["3","1"].map(|s| Some(s.to_owned()))]
    );
    for values in [
        [1.0, 1.0, -2.0],
        [1e16, 0.0, -1e16],
        [1e20, 0.0, -1e20],
        [1e16, -1e16, 0.0],
    ] {
        let docs = [
            vec![json!({"id":1})],
            values
                .into_iter()
                .map(|v| json!({"owner":1,"rate":v}))
                .collect(),
        ];
        let rows = run("SELECT AVG(e.rate) AS mean FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id",
                       &docs, &[("mean",Type::FLOAT8)]);
        assert_eq!(rows[0][0].as_deref().unwrap().parse::<f64>().unwrap(), 0.0);
    }
    for (a, b, expected) in [
        (1e308, 1e308, 1e308),
        (1e308, -1e308, 0.0),
        (-1e308, -1e308, -1e308),
    ] {
        let docs = [
            vec![json!({"id":1})],
            vec![json!({"owner":1,"rate":a}), json!({"owner":1,"rate":b})],
        ];
        let rows = run("SELECT AVG(e.rate) AS mean FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.id",
                       &docs, &[("mean",Type::FLOAT8)]);
        assert_eq!(
            rows[0][0].as_deref().unwrap().parse::<f64>().unwrap(),
            expected
        );
    }
}

#[test]
fn join_global_aggregate_includes_empty_input() {
    let sql =
        "SELECT COUNT(*), SUM(e.amount) AS total FROM Accounts a JOIN Entries e ON a.id = e.owner";
    let fields = [("count", Type::INT8), ("total", Type::INT8)];
    let docs = [
        vec![json!({"id":1})],
        vec![json!({"owner":1,"amount":4}), json!({"owner":1,"amount":9})],
    ];
    assert_eq!(
        run(sql, &docs, &fields),
        [["2", "13"].map(|s| Some(s.to_owned()))]
    );
    assert_eq!(
        run(sql, &[vec![], vec![]], &fields),
        [[Some("0".into()), None]]
    );
    assert!(run(&format!("{sql} OFFSET 1"), &docs, &fields).is_empty());
}

#[test]
fn join_refuses_shapes_that_would_change_the_answer() {
    use crate::error::PgCompatError;
    let from = "FROM Accounts a JOIN Entries e ON a.id = e.owner";
    for sql in [
        format!("SELECT COUNT(*) AS n {from} GROUP BY a.id ORDER BY n DESC LIMIT 1"),
        format!("SELECT COUNT(*) {from} GROUP BY a.id HAVING COUNT(*) > 1"),
        format!("SELECT DISTINCT COUNT(*) {from} GROUP BY a.id"),
        format!("SELECT a.id, COUNT(*) {from} GROUP BY ALL"),
        format!("SELECT SUM(e.amount) FILTER (WHERE e.amount > 15) {from} GROUP BY a.id"),
        format!("SELECT SUM(e.amount) OVER () {from} GROUP BY a.id"),
        format!("SELECT SUM(e.amount ORDER BY e.id) {from} GROUP BY a.id"),
        format!("SELECT * {from} ORDER BY a.id"),
        format!("SELECT e.* {from} ORDER BY e.owner"),
        "SELECT a.id FROM Accounts a JOIN Entries e ON a.id <> e.owner".into(),
        "SELECT a.id FROM Accounts a JOIN Entries e ON a.id >= e.owner".into(),
    ] {
        assert!(
            matches!(sql_to_graphql(&sql), Err(PgCompatError::UnsupportedSql(_))),
            "{sql}"
        );
    }
    let err =
        sql_to_graphql("SELECT a.id FROM Accounts a JOIN Entries a ON a.id = owner").unwrap_err();
    let PgWireError::UserError(info) = super::super::translation_error(err) else {
        panic!("expected alias error")
    };
    assert_eq!(info.code, "42712");
}

#[test]
fn join_translation_never_discards_outer_clauses_or_later_from_items() {
    let sql = "SELECT a.id FROM Accounts a JOIN Entries e ON a.id = e.owner";
    assert_eq!(plan(&format!("(({sql} LIMIT 1))")).limit, 1);
    for (query, offset, limit) in [
        (format!("(({sql}) LIMIT 0)"), 0, 0),
        (format!("({sql}) OFFSET 1"), 1, usize::MAX),
        (format!("({sql} LIMIT 3 OFFSET 2) LIMIT 5 OFFSET 1"), 3, 2),
        (format!("({sql} LIMIT 1) OFFSET 2"), 1, 0),
    ] {
        let executed = plan(&query);
        assert_eq!((executed.offset, executed.limit), (offset, limit));
        assert_eq!(describe_plan(&query).unwrap().unwrap(), executed);
    }
    for (sql, message) in [
        (
            format!("({sql}) ORDER BY id"),
            "ORDER BY or FETCH with parenthesized JOIN",
        ),
        (
            format!("({sql}) FETCH FIRST 1 ROW ONLY"),
            "ORDER BY or FETCH with parenthesized JOIN",
        ),
        (
            "SELECT COUNT(*) FROM Accounts a, Entries e JOIN Entries c ON e.owner = c.owner".into(),
            "exactly one FROM table is required",
        ),
        (
            "SELECT COUNT(ALL *) FROM Accounts a JOIN Entries e ON a.id = e.owner".into(),
            "unsupported JOIN aggregate: COUNT(ALL *)",
        ),
    ] {
        let error = format!("unsupported SQL: {message}");
        assert_eq!(
            sql_to_graphql(&sql).unwrap_err().to_string(),
            error,
            "{sql}"
        );
        assert_eq!(describe_plan(&sql).unwrap_err().to_string(), error, "{sql}");
    }
    let err =
        sql_to_graphql("SELECT z.id FROM Accounts a JOIN Entries e ON a.id = e.owner").unwrap_err();
    let PgWireError::UserError(info) = super::super::translation_error(err) else {
        panic!("expected a missing FROM entry")
    };
    assert_eq!(info.code, "42P01");
    assert_eq!(info.message, "missing FROM-clause entry for table \"z\"");
}

#[test]
fn join_group_keys_prefer_inputs_and_fall_back_to_column_aliases() {
    let from = "FROM Accounts a JOIN Entries e ON a.id = e.owner";
    let docs = [
        vec![json!({"id":1,"name":"a"})],
        vec![
            json!({"owner":1,"amount":2,"rate":1.0}),
            json!({"owner":1,"amount":3,"rate":2.0}),
        ],
    ];
    assert_eq!(
        run(
            &format!("SELECT a.id, SUM(e.amount) AS id {from} GROUP BY id"),
            &docs,
            &[("id", Type::INT8), ("id", Type::INT8)]
        ),
        [[Some("1".into()), Some("5".into())]]
    );
    assert_eq!(
        run(
            &format!("SELECT COUNT(*) AS rate {from} GROUP BY rate"),
            &docs,
            &[("rate", Type::INT8)]
        ),
        [[Some("1".into())], [Some("1".into())]]
    );
    assert_eq!(
        run(
            &format!("SELECT a.name AS account, COUNT(*) {from} GROUP BY account"),
            &docs,
            &[("account", Type::TEXT), ("count", Type::INT8)]
        ),
        [[Some("a".into()), Some("2".into())]]
    );
    for (projection, key, code) in [
        ("a.name AS rate, COUNT(*)", "rate", "42803"),
        ("a.name AS amount, COUNT(*)", "amount", "42702"),
        ("a.id AS x, e.amount AS x", "x", "42702"),
        ("COUNT(*) AS n", "n", "42803"),
        ("COUNT(rate) AS n, COUNT(e.rate) AS n", "n", "42803"),
        ("COUNT(rate) AS n, COUNT(e.amount) AS n", "n", "42702"),
        ("COUNT(a.amount) AS n, COUNT(e.amount) AS n", "n", "42702"),
        ("COUNT(rate) AS n, SUM(e.rate) AS n", "n", "42702"),
        ("COUNT(rate) AS n, COUNT(DISTINCT rate) AS n", "n", "42702"),
        ("MIN(rate) AS n, MIN(DISTINCT rate) AS n", "n", "42702"),
        ("COUNT(*) AS x, COUNT(e.amount) AS x", "x", "42702"),
        ("SUM(e.amount)", "sum_amount", "42703"),
        ("SUM(e.amount)", "sum", "42803"),
        ("SUM(e.amount) AS sum_amount", "sum_amount", "42803"),
        ("a.name AS x", "e.x", "42703"),
    ] {
        let query = plan(&format!("SELECT {projection} {from} GROUP BY {key}"));
        let Err(PgWireError::UserError(info)) = GroupedJoin::bind(&query, &collections()) else {
            panic!("expected a grouping error for {projection} GROUP BY {key}");
        };
        assert_eq!(info.code, code, "{projection} GROUP BY {key}");
    }
}

/// The label of an output column is free text however it is quoted, and a key
/// that is one groups as the column it labels does. A key that labels nothing
/// is a column name like any other.
#[test]
fn a_join_group_key_that_is_a_label_with_a_space_groups_as_its_column() {
    let from = "FROM Accounts a JOIN Entries e ON a.id = e.owner";
    let docs = [
        vec![json!({"id":1,"name":"a"}), json!({"id":2,"name":"b"})],
        vec![
            json!({"owner":1,"amount":2}),
            json!({"owner":1,"amount":3}),
            json!({"owner":2,"amount":5}),
        ],
    ];
    let types = [("user name", Type::TEXT), ("total rows", Type::INT8)];
    let by_label = run(
        &format!(
            r#"SELECT a.name AS "user name", COUNT(*) AS "total rows" {from} GROUP BY "user name""#
        ),
        &docs,
        &types,
    );
    let by_column = run(
        &format!(
            r#"SELECT a.name AS "user name", COUNT(*) AS "total rows" {from} GROUP BY a.name"#
        ),
        &docs,
        &types,
    );
    assert_eq!(
        by_label,
        [["a", "2"], ["b", "1"]].map(|row| row.map(|text| Some(text.to_owned())))
    );
    assert_eq!(by_label, by_column);
    for key in [
        r#""nothing here""#,
        r#""x } other { _docID""#,
        r#"a."user name""#,
    ] {
        let sql = format!(r#"SELECT a.name AS "user name", COUNT(*) {from} GROUP BY {key}"#);
        assert!(
            sql_to_graphql(&sql)
                .unwrap_err()
                .to_string()
                .contains("Names must match"),
            "{sql}"
        );
    }
}

/// A key that is a label may also be a stored column of an input, and that
/// column is what the request reads: it is held to a GraphQL name.
#[test]
#[mantra_macros::req_test("defra.pg_compat.identifiers")]
fn a_join_group_key_that_binds_a_stored_column_is_a_name_whatever_it_labels() {
    let hostile = "x } other { _docID";
    let [accounts, _] = collections();
    let entries = Arc::new(CollectionVersion::new(
        "Entries",
        "version",
        "Entries",
        ["owner", hostile]
            .map(|name| {
                FieldDescription::new(
                    name,
                    name,
                    FieldKind::Scalar(ScalarKind::NillableInt),
                    CType::LwwRegister,
                )
            })
            .to_vec(),
    ));
    let joined = plan(&format!(
        r#"SELECT a.name AS "{hostile}", COUNT(*) FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.name, "{hostile}""#
    ));
    let Err(PgWireError::UserError(info)) = GroupedJoin::bind(&joined, &[accounts, entries]) else {
        panic!("the stored column became part of a request");
    };
    assert_eq!(info.code, "42601");
    assert!(
        info.message.contains(&schema::name_refusal(hostile)),
        "{}",
        info.message
    );
}

#[test]
fn join_on_binds_each_visible_input_before_any_rows_are_read() {
    for (on, code, message) in [
        (
            "a.id = e.bogus",
            "42703",
            "column \"e.bogus\" does not exist",
        ),
        (
            "a.bogus = e.owner",
            "42703",
            "column \"a.bogus\" does not exist",
        ),
        (
            "name = name",
            "42702",
            "column reference \"name\" is ambiguous",
        ),
        (
            "a.id = id",
            "42601",
            "unsupported SQL: JOIN ON requires equality between keys of the new and a prior input",
        ),
    ] {
        let mut query = plan(&format!(
            "SELECT COUNT(*) FROM Accounts a JOIN Entries e ON {on}"
        ));
        let Err(PgWireError::UserError(info)) = BoundJoin::bind(&mut query, &collections()) else {
            panic!("expected an ON error for {on}");
        };
        assert_eq!(info.code, code);
        assert_eq!(info.message, message);
    }

    let mut query = plan(
        "SELECT x.name FROM Accounts a JOIN Entries e ON owner = id JOIN Accounts x ON x.id = owner",
    );
    let [accounts, entries] = collections();
    let bound = BoundJoin::bind(&mut query, &[accounts.clone(), entries, accounts]).unwrap();
    let docs = [
        vec![json!({"id":4})],
        vec![json!({"owner":4})],
        vec![json!({"id":4, "name":"joined"})],
    ];
    let mut walker = JoinWalker::new(bound.plan, &docs);
    assert!(walker.advance().now_or_never().unwrap().unwrap());
    assert_eq!(walker.row[2]["name"], "joined");
}

#[test]
fn join_row_types_and_sources_do_not_depend_on_the_first_result() {
    let sql = "SELECT a.id AS p, owner AS q, rate AS r \
               FROM Accounts a LEFT JOIN Entries e ON owner = id WHERE a.id > ";
    let mut described = describe_plan(&format!("{sql}$1")).unwrap().unwrap();
    let bound = BoundJoin::bind(&mut described, &collections()).unwrap();
    let Projection::Rows(fields) = bound.projection else {
        panic!("expected a row projection");
    };
    let expected = [("p", Type::INT8), ("q", Type::INT8), ("r", Type::FLOAT8)];
    assert_eq!(fields.len(), expected.len());
    for (field, (alias, ty)) in fields.iter().zip(&expected) {
        assert_eq!(field.name(), *alias);
        assert_eq!(field.datatype(), ty);
    }
    let rows = |docs: &[Vec<Value>]| {
        let mut query = plan(&format!("{sql}0"));
        let bound = BoundJoin::bind(&mut query, &collections()).unwrap();
        let Projection::Rows(fields) = bound.projection else {
            panic!("expected a row projection");
        };
        let mut walker = JoinWalker::new(bound.plan, docs);
        decode(
            encode_join_rows(&mut walker, fields, Budget::DEFAULT)
                .now_or_never()
                .unwrap()
                .unwrap(),
            &expected,
        )
    };
    assert!(rows(&[vec![], vec![]]).is_empty());
    assert_eq!(
        rows(&[
            vec![json!({"id":1}), json!({"id":2})],
            vec![json!({"owner":2,"rate":1.5})]
        ]),
        [
            [Some("1".into()), None, None],
            [Some("2".into()), Some("2".into()), Some("1.5".into())]
        ]
    );
}

#[test]
fn join_filters_resolve_slots_before_pushdown() {
    let schemas = collections();
    let mut query = plan(
        "SELECT a.name AS account, COUNT(*) FROM Accounts a JOIN Entries e ON a.id = e.owner \
                      WHERE e.amount > 5 AND a.amount < 4 GROUP BY account",
    );
    let bound = BoundJoin::bind(&mut query, &schemas).unwrap();
    let rendered: Vec<_> = bound
        .filters
        .iter()
        .map(|slot| slot.iter().map(Filter::render).collect::<Vec<_>>())
        .collect();
    assert_eq!(
        rendered,
        [vec!["amount: {_lt: 4}"], vec!["amount: {_gt: 5}"]]
    );
    for (join, predicate, code) in [
        ("JOIN", "amount > 5", "42702"),
        ("JOIN", "a.amount > 5 OR e.amount > 5", "42601"),
        ("LEFT JOIN", "e.amount IS NULL", "42601"),
    ] {
        let mut query = describe_plan(&format!(
            "SELECT a.id FROM Accounts a {join} Entries e ON a.id = e.owner WHERE {predicate}"
        ))
        .unwrap()
        .unwrap();
        let Err(PgWireError::UserError(info)) = BoundJoin::bind(&mut query, &schemas) else {
            panic!("expected error for {predicate}")
        };
        assert_eq!(info.code, code);
    }
}

#[test]
fn grouped_join_describe_binds_parameters_and_propagates_errors() {
    let sql =
        "SELECT a.name AS account, COUNT(*) AS n FROM Accounts a JOIN Entries e ON a.id = e.owner \
               WHERE a.name = $1 GROUP BY account LIMIT $2 OFFSET $3";
    let plan = describe_plan(sql).unwrap().unwrap();
    let bound = GroupedJoin::bind(&plan, &collections()).unwrap();
    assert_eq!(bound.fields[0].datatype(), &Type::TEXT);
    assert_eq!(bound.fields[1].datatype(), &Type::INT8);
    assert!(describe_plan(
        "SELECT COUNT(*) FROM Accounts a JOIN Entries e ON a.id < e.owner GROUP BY a.name"
    )
    .is_err());
}

#[test]
fn grouped_join_yields_and_bounds_distinct_state() {
    let query = plan("SELECT COUNT(DISTINCT e.amount) AS n FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.name LIMIT 1 OFFSET 1");
    let mut entries = vec![json!({"owner":1,"amount":2})];
    entries.extend((0..512).map(|i| json!({"owner":2,"amount":i})));
    entries.push(json!({"owner":1,"amount":3}));
    let docs = [
        vec![
            json!({"id":2,"name":"skip"}),
            json!({"id":1,"name":"page"}),
            json!({"id":2,"name":"after"}),
            json!({"id":1,"name":"page"}),
        ],
        entries,
    ];
    let edge = edge::testing::edge();
    edge.block_on(async {
        let group = GroupedJoin::bind(&query, &collections()).unwrap();
        let mut walker = JoinWalker::untyped(&query, &docs).await;
        let result = encode_grouped_join_rows(group, &mut walker, Budget(4096));
        futures::pin_mut!(result);
        assert!(futures::poll!(&mut result).is_pending(), "one poll cannot drain a large join");
        assert_eq!(decode(result.await.unwrap(), &[("n",Type::INT8)]), [[Some("2".to_owned())]]);
        let query = plan("SELECT COUNT(DISTINCT e.amount) FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY a.name LIMIT 1");
        let group = GroupedJoin::bind(&query, &collections()).unwrap();
        let mut walker = JoinWalker::untyped(&query, &docs).await;
        let Err(PgWireError::UserError(info)) = encode_grouped_join_rows(group, &mut walker, Budget(4096)).await else { panic!("DISTINCT must not grow without bound") };
        assert_eq!(info.code, "54000");
    }).unwrap();
}
