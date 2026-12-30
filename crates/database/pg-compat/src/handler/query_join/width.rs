use futures::FutureExt;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};
use serde_json::json;

use super::tests::{decode, plan};
use super::*;
use crate::bridge::join::describe_plan;

#[test]
fn join_requests_must_fit_before_dispatch() {
    for (predicate, args) in [
        ("", ""),
        ("WHERE a.id = 3", "(filter: {id: {_eq: 3}})"),
        (
            "WHERE a.id = 3 AND a.name = 'a\"\u{1}'",
            r#"(filter: {_and: [{id: {_eq: 3}}, {name: {_eq: "a\"\u0001"}}]})"#,
        ),
    ] {
        let mut query = plan(&format!(
            "SELECT a.id FROM Accounts a JOIN Entries e ON a.id = e.owner {predicate}"
        ));
        let bound = BoundJoin::bind(&mut query, &super::tests::collections()).unwrap();
        let filters = &bound.filters[0].predicates;
        let expected = format!("query {{ Accounts{args} {{ id name }} }}");
        assert_eq!(
            join_request("Accounts", filters, "id name", "", Budget(expected.len())).unwrap(),
            expected
        );
        let PgWireError::UserError(error) = join_request(
            "Accounts",
            filters,
            "id name",
            "",
            Budget(expected.len() - 1),
        )
        .unwrap_err() else {
            panic!("expected a working memory refusal");
        };
        assert_eq!(error.code, "54000");
    }
}

#[test]
#[mantra_macros::req_test("defra.query.pg_grouped_join")]
fn grouping_scratch_overlaps_retained_keys_but_not_encoded_rows() {
    let repeats = 128;
    let scratch = repeats * size_of::<Key>();
    let mut query = plan(&format!(
        "SELECT a.name FROM Accounts a JOIN Entries e ON a.id = e.owner GROUP BY {}a.name",
        "a.name,".repeat(repeats - 1)
    ));
    let name = "x".repeat(scratch);
    let docs = [
        vec![json!({"id": 1, "name": name})],
        vec![json!({"owner": 1}), json!({"owner": 1})],
    ];
    let mut run = |offset, bytes| {
        query.offset = offset;
        let group = GroupedJoin::bind(&query, &tests::collections()).unwrap();
        encode_grouped_join_rows(group, &mut JoinWalker::new(&query, &docs), Budget(bytes))
            .now_or_never()
            .unwrap()
    };

    // At 1.5 keys the lookup key fits, but not its retained copy.
    // Skip the sole group so row encoding cannot cause the refusal.
    assert!(matches!(
        run(1, scratch + scratch / 2),
        Err(PgWireError::UserError(info)) if info.code == "54000"
    ));
    // Encoding the name needs the space vacated by the lookup key.
    let rows = decode(
        run(0, 2 * scratch + scratch / 2).unwrap(),
        &[("name", Type::TEXT)],
    );
    assert_eq!(rows, [[Some(name)]]);
}

#[test]
fn a_join_cannot_describe_more_columns_than_a_data_row_can_carry() {
    let schemas = [source("A", "id label"), source("B", "id")];
    for sql in [
        "SELECT COUNT(*) FROM A JOIN B ON A.id = B.id",
        "SELECT A.* FROM A JOIN B ON A.id = B.id",
    ] {
        let mut query = plan(sql);
        if query.grouped() {
            let JoinItem::Aggregate { expr, .. } = query.projection.remove(0) else {
                panic!("expected COUNT(*)");
            };
            query.projection.resize_with(32768, || JoinItem::Aggregate {
                table: None,
                expr: expr.clone(),
                explicit_alias: false,
            });
        } else {
            query
                .projection
                .resize_with(16384, || JoinItem::Wildcard(Some(0)));
        }
        let Err(PgWireError::UserError(error)) = BoundJoin::bind(&mut query, &schemas) else {
            panic!("an oversized JOIN must fail during binding");
        };
        assert_eq!(error.code, "54011");
    }
}

fn source(table: &str, names: &str) -> Arc<CollectionVersion> {
    let fields = names
        .split_whitespace()
        .map(|name| FieldDescription::new(name, name, FieldKind::string(), CType::LwwRegister))
        .collect();
    Arc::new(CollectionVersion::new(table, "version", table, fields))
}

fn rows(
    sql: &str,
    schemas: &[Arc<CollectionVersion>],
    docs: &[Vec<Value>],
    expected: &[(&str, Type)],
) -> Vec<Vec<Option<String>>> {
    let mut query = plan(sql);
    let bound = BoundJoin::bind(&mut query, schemas).unwrap();
    let mut budget = Budget::DEFAULT;
    let mut walker = JoinWalker::bound(bound.plan, docs, bound.on, &mut budget)
        .now_or_never()
        .unwrap()
        .unwrap();
    let response = match bound.projection {
        Projection::Rows(fields) => encode_join_rows(&mut walker, fields, budget).now_or_never(),
        Projection::Grouped(group) => {
            encode_grouped_join_rows(group, &mut walker, budget).now_or_never()
        }
    };
    let decoded = decode(response.unwrap().unwrap(), expected);
    if !bound.plan.grouped() {
        assert_eq!(walker.visited, decoded.len());
    }
    decoded
}

fn text_rows(
    sql: &str,
    schemas: &[Arc<CollectionVersion>],
    docs: &[Vec<Value>],
    names: &str,
) -> Vec<Vec<Option<String>>> {
    let fields: Vec<_> = names.split_whitespace().map(|s| (s, Type::TEXT)).collect();
    rows(sql, schemas, docs, &fields)
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.group_page")]
fn a_miss_groups_with_null_but_not_empty_text() {
    let schemas = [source("People", "x"), source("Passes", "id label")];
    let docs = [
        vec![json!({"x":"a"}), json!({"x":"b"}), json!({"x":"c"})],
        vec![
            json!({"id":"b", "label":""}),
            json!({"id":"c", "label":null}),
        ],
    ];
    let result = rows(
        "SELECT s.label AS bucket, COUNT(*) AS n FROM People P LEFT JOIN Passes s ON P.x = s.id GROUP BY s.label",
        &schemas,
        &docs,
        &[("bucket", Type::TEXT), ("n", Type::INT8)],
    );
    assert_eq!(
        result,
        [
            [None, Some("2".into())],
            [Some("".into()), Some("1".into())]
        ]
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_float_slot_keeps_its_type_across_misses_and_integral_samples() {
    let reading = query::parse_sdl("type Reading { id: String price: Float }")
        .unwrap()
        .remove(0);
    let schemas = [source("Person", "x"), Arc::new(reading)];
    let docs = [
        vec![json!({"x":"a"}), json!({"x":"b"}), json!({"x":"c"})],
        vec![json!({"id":"b", "price":1}), json!({"id":"c", "price":1.5})],
    ];
    let from = "FROM Person p LEFT JOIN Reading r ON p.x = r.id";
    for take in [3, 1, 0] {
        let result = rows(
            &format!("SELECT Reading.price AS v {from} LIMIT {take}"),
            &schemas,
            &docs,
            &[("v", Type::FLOAT8)],
        );
        assert_eq!(result.len(), take);
        if take == 3 {
            assert_eq!(result[0][0], None);
            assert_eq!(result[2][0].as_deref(), Some("1.5"));
        }
    }
    let grouped = rows(
        &format!("SELECT COUNT(*) AS n, r.price AS v {from} GROUP BY r.price"),
        &schemas,
        &docs,
        &[("n", Type::INT8), ("v", Type::FLOAT8)],
    );
    assert_eq!(grouped.len(), 3);
    assert_eq!(grouped[0], [Some("1".into()), None]);
    assert_eq!(grouped[2], [Some("1".into()), Some("1.5".into())]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_parenthesised_join_describes_the_columns_it_executes() {
    let sql = "(SELECT n.ordinal FROM JoinA p LEFT JOIN JoinNumber n ON p.bucket = n.label) LIMIT";
    let mut described = describe_plan(&format!("{sql} $1")).unwrap().unwrap();
    let mut executed = plan(&format!("{sql} 1"));
    let schemas = [
        source("JoinA", "bucket"),
        Arc::new(
            query::parse_sdl("type JoinNumber { ordinal: Int label: String }")
                .unwrap()
                .remove(0),
        ),
    ];
    let fields = |query: &mut JoinPlan| {
        let Projection::Rows(fields) = BoundJoin::bind(query, &schemas).unwrap().projection else {
            panic!("expected ordinary rows")
        };
        fields
    };
    let header = fields(&mut described);
    assert_eq!(header, fields(&mut executed));
    assert_eq!(header[0].datatype(), &Type::INT8);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_plain_select_is_not_a_join_to_describe() {
    assert!(describe_plan("SELECT name FROM User").unwrap().is_none());
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_quoted_star_qualifier_binds_only_its_own_table() {
    let schemas = [source("People", "x name"), source("Passes", "id")];
    let docs = [vec![json!({"x":"7","name":"Ann"})], vec![json!({"id":"7"})]];
    for (item, header, values) in [
        (r#""*".name"#, "name", vec!["Ann"]),
        (r#""*".*"#, "x name", vec!["7", "Ann"]),
        ("*", "x name id", vec!["7", "Ann", "7"]),
    ] {
        let sql = format!(r#"SELECT {item} FROM People AS "*" LEFT JOIN Passes s ON "*".x = s.id"#);
        let result = text_rows(&sql, &schemas, &docs, header);
        assert_eq!(
            result[0],
            values
                .into_iter()
                .map(|s| Some(s.to_owned()))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_quoted_star_without_a_match_is_a_missing_relation() {
    let sql = r#"SELECT "*".* FROM People LEFT JOIN Passes s ON People.x = s.id"#;
    let err = describe_plan(sql).unwrap_err();
    let PgWireError::UserError(error) = super::super::translation_error(err) else {
        panic!("expected a missing relation")
    };
    assert_eq!(error.code, "42P01");
    assert_eq!(error.message, r#"relation "*" does not exist"#);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn interleaved_items_keep_select_order_across_a_limited_left_join() {
    let result = text_rows(
        "SELECT S.id, P.x AS id, S.* FROM P LEFT JOIN S ON P.x = S.id LIMIT 1",
        &[source("P", "x"), source("S", "id z")],
        &[
            vec![json!({"x":"miss"}), json!({"x":"7"})],
            vec![json!({"id":"7"}), json!({"id":"8","z":"later"})],
        ],
        "id id id z",
    );
    assert_eq!(result, [[None, Some("miss".into()), None, None]]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_left_join_miss_pads_the_projection_a_hit_fills() {
    let result = text_rows(
        "SELECT P.id, P.*, S.* FROM P LEFT JOIN S ON P.id = S.pid LIMIT 2",
        &[source("P", "id"), source("S", "pid sid title")],
        &[
            vec![json!({"id":"1"}), json!({"id":"2"})],
            vec![
                json!({"pid":"2", "sid":"7", "title":"one"}),
                json!({"pid":"2", "sid":"8", "title":"two"}),
            ],
        ],
        "id id pid sid title",
    );
    assert_eq!(result[0][2..], [None, None, None]);
    assert_eq!(
        result[1][2..],
        [Some("2".into()), Some("7".into()), Some("one".into())]
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_repeated_left_join_wildcard_expands_each_occurrence_once() {
    let result = text_rows(
        "SELECT * FROM P LEFT JOIN S ON P.y = S.id LEFT JOIN S ON P.x = S.id",
        &[source("P", "x y"), source("S", "id"), source("S", "id")],
        &[
            vec![json!({"x":"1", "y":"7"})],
            vec![json!({"id":"7"})],
            vec![json!({"id":"7"})],
        ],
        "x y id id",
    );
    assert_eq!(result[0][2..], [Some("7".into()), None]);
}

const CHAIN: &str = "FROM parent AS p LEFT JOIN s ON p.x = s.id LEFT JOIN s AS t ON p.y = t.id LEFT JOIN u ON t.uid = u.id";

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn aliased_left_join_preserves_slots_through_a_chained_join() {
    let result = text_rows(
        &format!("SELECT p.x, s.*, s.*, t.label, u.code {CHAIN}"),
        &[
            source("parent", "x y"),
            source("s", "id"),
            source("s", "id label uid"),
            source("u", "id code"),
        ],
        &[
            vec![json!({"x":"7","y":"miss"}), json!({"x":"7","y":"hit"})],
            vec![json!({"id":"7"})],
            vec![json!({"id":"hit","label":"label-a","uid":"9"})],
            vec![json!({"id":"9","code":"code-z"})],
        ],
        "x id id label code",
    );
    assert_eq!(result.len(), 2);
    assert_eq!(
        result[0],
        [
            Some("7".into()),
            Some("7".into()),
            Some("7".into()),
            None,
            None
        ]
    );
    assert_eq!(
        result[1],
        ["7", "7", "7", "label-a", "code-z"].map(|s| Some(s.to_owned()))
    );
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn an_aliased_occurrence_fetches_its_own_columns_and_key() {
    let mut query = plan(&format!("SELECT p.x, s.*, t.label, u.code {CHAIN}"));
    let schemas = [
        source("parent", "x y"),
        source("s", "id label uid extra"),
        source("s", "id label uid extra"),
        source("u", "id code"),
    ];
    let bound = BoundJoin::bind(&mut query, &schemas).unwrap();
    assert_eq!(bound.plan.joins[2].left.slot(), 2);
    for (table, expected) in ["x y", "extra id label uid", "id label uid", "code id"]
        .into_iter()
        .enumerate()
    {
        let fields = build_field_list(bound.plan, table, None);
        let mut fields: Vec<_> = fields.split_whitespace().collect();
        fields.sort_unstable();
        assert_eq!(fields.join(" "), expected);
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn an_aliased_join_does_not_take_another_occurrences_slot() {
    let result = text_rows(
        "SELECT s.*, s.* FROM p LEFT JOIN s ON p.x = s.id LEFT JOIN s AS t ON p.y = t.id",
        &[source("p", "x y"), source("s", "id"), source("s", "id")],
        &[
            vec![json!({"x":"7","y":"miss"})],
            vec![json!({"id":"7"})],
            vec![json!({"id":"7"})],
        ],
        "id id",
    );
    assert_eq!(result, [[Some("7".into()), Some("7".into())]]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn a_repeated_qualified_wildcard_preserves_both_projections() {
    let result = text_rows(
        "SELECT P.*, S.*, S.* FROM P LEFT JOIN S ON P.x = S.id",
        &[source("P", "x"), source("S", "id")],
        &[
            vec![json!({"x":"7"}), json!({"x":"miss"})],
            vec![json!({"id":"7"})],
        ],
        "x id id",
    );
    assert_eq!(result[0][1..], [Some("7".into()), Some("7".into())]);
    assert_eq!(result[1][1..], [None, None]);
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.join.width")]
fn an_empty_join_side_still_resolves_its_requested_fields() {
    let result = text_rows(
        "SELECT S.* FROM P LEFT JOIN S ON P.x = S.pid",
        &[source("P", "x"), source("S", "_docID title pid")],
        &[vec![json!({"x":"7"})], vec![]],
        "_docID title pid",
    );
    assert_eq!(result, [[None, None, None]]);
}
