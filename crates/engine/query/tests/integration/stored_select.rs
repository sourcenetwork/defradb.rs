//! A view's query as its definition stores it: Go's `request.Select` JSON,
//! byte for byte, every clause of every nested selection and aggregate
//! target included (`defra.view.stored_query`).

/// The bytes a view over `source` stores, as `AddView` writes them: parsed
/// with no schema, then encoded as Go's `request.Select`.
fn stored(source: &str) -> String {
    let wrapped = format!("query {{ {source} }}");
    let select = query::parse_query_with_limits(&wrapped, None, query::QueryLimits::default())
        .unwrap()
        .remove(0);
    let bytes = schema::query_select_json_bytes(&query::select_to_go_json(&select)).unwrap();
    String::from_utf8(bytes).unwrap()
}

/// The JSON Go writes for a select with these members, the rest left empty.
fn go_select(name: &str, fields: &str, clauses: &[(&str, &str)]) -> String {
    let member = |key: &str, empty: &str| {
        clauses
            .iter()
            .find(|(clause, _)| *clause == key)
            .map_or(empty.to_string(), |(_, value)| value.to_string())
    };
    format!(
        r#"{{"Name":"{name}","Alias":{},"Fields":[{fields}],"Limit":{},"Offset":{},"OrderBy":{},"Filter":{},"DocIDs":null,"CIDs":null,"GroupBy":{},"ShowDeleted":false,"IsEncrypted":false}}"#,
        member("Alias", "null"),
        member("Limit", "null"),
        member("Offset", "null"),
        member("OrderBy", "null"),
        member("Filter", "null"),
        member("GroupBy", "null"),
    )
}

fn field(name: &str) -> String {
    format!(r#"{{"Name":"{name}","Alias":null}}"#)
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn order_and_limit_are_stored_as_go_writes_them() {
    assert_eq!(
        stored("User(order: {age: ASC}, limit: 2, offset: 1) { name }"),
        go_select(
            "User",
            &field("name"),
            &[
                ("Limit", "2"),
                ("Offset", "1"),
                (
                    "OrderBy",
                    r#"{"Conditions":[{"Fields":["age"],"Direction":"ASC"}]}"#
                ),
            ],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn an_order_through_a_relation_stores_its_field_path() {
    assert_eq!(
        stored("Book(order: [{author: {name: DESC}}, {title: ASC}]) { title }"),
        go_select(
            "Book",
            &field("title"),
            &[(
                "OrderBy",
                r#"{"Conditions":[{"Fields":["author","name"],"Direction":"DESC"},{"Fields":["title"],"Direction":"ASC"}]}"#
            )],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn group_by_is_stored_with_its_group() {
    let group = go_select("GROUP", &field("title"), &[]);
    assert_eq!(
        stored("Book(groupBy: [genre]) { genre GROUP { title } }"),
        go_select(
            "Book",
            &format!("{},{group}", field("genre")),
            &[("GroupBy", r#"{"Fields":["genre"]}"#)],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn an_aggregate_stores_every_clause_of_its_target() {
    let target = r#"{"Limit":2,"Offset":null,"OrderBy":{"Conditions":[{"Fields":["rating"],"Direction":"DESC"}]},"Filter":{"Conditions":{"rating":{"_gt":3}}},"GroupBy":null,"HostName":"books","ChildName":"price"}"#;
    assert_eq!(
        stored(
            "Author { name total: SUM(books: {field: price, filter: {rating: {_gt: 3}}, order: {rating: DESC}, limit: 2}) }"
        ),
        go_select(
            "Author",
            &format!(
                r#"{},{{"Name":"SUM","Alias":"total","Targets":[{target}]}}"#,
                field("name")
            ),
            &[],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_target_without_a_field_stores_an_empty_child_name() {
    let target = r#"{"Limit":null,"Offset":null,"OrderBy":null,"Filter":null,"GroupBy":null,"HostName":"books","ChildName":""}"#;
    assert_eq!(
        stored("Author { COUNT(books: {}) }"),
        go_select(
            "Author",
            &format!(r#"{{"Name":"COUNT","Alias":null,"Targets":[{target}]}}"#),
            &[],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn an_inline_array_order_names_no_field() {
    let target = r#"{"Limit":1,"Offset":null,"OrderBy":{"Conditions":[{"Fields":null,"Direction":"ASC"}]},"Filter":null,"GroupBy":null,"HostName":"tags","ChildName":""}"#;
    assert_eq!(
        stored("Book { MIN(tags: {order: ASC, limit: 1}) }"),
        go_select(
            "Book",
            &format!(r#"{{"Name":"MIN","Alias":null,"Targets":[{target}]}}"#),
            &[],
        )
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_nested_selection_stores_its_clauses_and_aggregates() {
    let target = r#"{"Limit":null,"Offset":null,"OrderBy":null,"Filter":null,"GroupBy":null,"HostName":"tags","ChildName":""}"#;
    let books = go_select(
        "books",
        &format!(
            r#"{},{{"Name":"COUNT","Alias":"tagCount","Targets":[{target}]}}"#,
            field("title")
        ),
        &[
            ("Limit", "1"),
            (
                "OrderBy",
                r#"{"Conditions":[{"Fields":["rating"],"Direction":"ASC"}]}"#,
            ),
            ("Filter", r#"{"Conditions":{"rating":{"_gt":1}}}"#),
        ],
    );
    assert_eq!(
        stored(
            "Author { name books(filter: {rating: {_gt: 1}}, order: {rating: ASC}, limit: 1) { title tagCount: COUNT(tags: {}) } }"
        ),
        go_select("Author", &format!("{},{books}", field("name")), &[])
    );
}

#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn filter_keys_are_sorted_as_go_sorts_a_map() {
    assert_eq!(
        stored(r#"User(filter: {name: {_eq: "Ann"}, age: {_lt: 9, _gt: 1}}) { name }"#),
        go_select(
            "User",
            &field("name"),
            &[(
                "Filter",
                r#"{"Conditions":{"age":{"_gt":1,"_lt":9},"name":{"_eq":"Ann"}}}"#
            )],
        )
    );
}
