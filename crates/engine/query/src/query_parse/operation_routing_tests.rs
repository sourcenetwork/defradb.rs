use super::selection_collection::SelectionCollector;
use super::*;

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn duplicate_mutations_are_rejected_before_routing() {
    let export = r#"mutation M { add_User(input: {name: "a"}) { _docID @export(as: "id") } }
        mutation M { add_User(input: {name: "b"}) { _docID } }"#;
    assert_eq!(
        parse_request_with_variables(export, None, Some("M"))
            .unwrap_err()
            .to_string(),
        "introspection error: operation M is defined twice"
    );
    let query = r#"mutation M { one: add_User(input: {name: "a"}) { _docID } }
        mutation M { two: add_User(input: {name: "b"}) { _docID } }
        query Kind { __typename }"#;
    for operation in ["M", "Kind"] {
        let error = parse_request_with_variables(query, None, Some(operation)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "introspection error: operation M is defined twice"
        );
    }
    let query = r#"mutation M {
        one: add_User(input: {name: "a"}) { _docID }
        two: add_User(input: {name: "b"}) { _docID }
    } query Kind { __typename }"#;
    let ParsedOperation::Mutation { mutations, .. } =
        parse_request_with_variables(query, None, Some("M")).unwrap()
    else {
        panic!("expected mutations")
    };
    assert_eq!(mutations.len(), 2);
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn shared_root_fragments_expand_once_without_hiding_aliases() {
    let query = "query Read { ...A ...A alias: User { _docID } } query Kind { __typename }
        fragment A on Query { ...B ...B }
        fragment B on Query { User { _docID } }";
    let ParsedOperation::Query { selects, .. } =
        parse_request_with_variables(query, None, Some("Read")).unwrap()
    else {
        panic!("expected selects")
    };
    assert_eq!(selects.len(), 2);
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_diamond_visits_each_body_once_per_parent() {
    for levels in 0..=8 {
        let mut query = "query Read { User { ...F0 ...F0 } } query Kind { __typename }".to_string();
        for level in 0..levels {
            query.push_str(&format!(
                " fragment F{level} on User {{ ...F{} ...F{} }}",
                level + 1,
                level + 1
            ));
        }
        query.push_str(&format!(" fragment F{levels} on User {{ name }}"));
        let document = parse_document(&query).unwrap();
        let fragments: FragmentMap<'_, '_> = document
            .definitions
            .iter()
            .filter_map(|definition| match definition {
                Definition::Fragment(fragment) => Some((fragment.name.clone(), fragment)),
                _ => None,
            })
            .collect();
        let Definition::Operation(OperationDefinition::Query(operation)) = &document.definitions[0]
        else {
            panic!("expected query")
        };
        let Selection::Field(parent) = &operation.selection_set.items[0] else {
            panic!("expected parent")
        };
        let mut collector = SelectionCollector::default();
        let mut visiting = FragmentPath::new(QueryLimits::default());
        collector
            .collect(&parent.selection_set, None, &fragments, &mut visiting)
            .unwrap();
        assert_eq!(collector.selections_visited, 2 * levels + 3);
        assert_eq!(collector.fields.len(), 1);
        assert_eq!(collector.mapping.field_count(), 1);
    }
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_aliases_have_independent_collectors() {
    let query =
        "query Read { left: User { ...A ...A } right: User { ...A } } query Kind { __typename }
        fragment A on User { name first: friend { ...B ...B } second: friend { ...B } }
        fragment B on User { _docID }";
    let ParsedOperation::Query { selects, .. } =
        parse_request_with_variables(query, None, Some("Read")).unwrap()
    else {
        panic!("expected query")
    };
    assert_eq!(selects.len(), 2);
    for (select, alias) in selects.iter().zip(["left", "right"]) {
        assert_eq!(select.field.output_name(), alias);
        assert_eq!(select.fields.len(), 3);
        assert_eq!(select.document_mapping.field_count(), 3);
        for (field, alias) in select.fields[1..].iter().zip(["first", "second"]) {
            let Requestable::Select(child) = field else {
                panic!("expected relation")
            };
            assert_eq!(child.field.output_name(), alias);
            assert_eq!(child.fields.len(), 1);
            assert_eq!(child.document_mapping.field_count(), 1);
        }
    }
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_limits_count_semantic_fields_and_keep_zero_unlimited() {
    let query = "query Read { User { ...A ...B } } query Kind { __typename }
        fragment A on User { friend(limit: 1, offset: 2) { name } }
        fragment B on User { friend(offset: 2, limit: 1) { name } }";
    let limits = QueryLimits {
        max_query_width: 1,
        ..QueryLimits::default()
    };
    parse_request_with_limits(query, None, Some("Read"), limits).unwrap();
    assert!(parse_request_with_limits(
        query,
        None,
        Some("Read"),
        QueryLimits {
            max_query_depth: 1,
            ..limits
        }
    )
    .unwrap_err()
    .to_string()
    .contains("maximum nesting depth of 1"));
    parse_request_with_limits(
        query,
        None,
        Some("Read"),
        QueryLimits {
            max_query_depth: 2,
            ..limits
        },
    )
    .unwrap();
    let aliased = query.replace("friend(offset", "other: friend(offset");
    assert!(
        parse_request_with_limits(&aliased, None, Some("Read"), limits)
            .unwrap_err()
            .to_string()
            .contains("maximum field width of 1")
    );
    parse_request_with_limits(
        &aliased,
        None,
        Some("Read"),
        QueryLimits {
            max_query_width: 0,
            max_query_depth: 0,
            ..limits
        },
    )
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_collection_preserves_first_parse_error() {
    for (fields, expected) in [
        (
            r#"friend(limit: "bad") { name } ...Missing"#,
            "expected integer value",
        ),
        (
            r#"...Missing friend(limit: "bad") { name }"#,
            "Unknown fragment \"Missing\".",
        ),
    ] {
        let query = format!("query Read {{ User {{ {fields} }} }} query Kind {{ __typename }}");
        assert_eq!(
            parse_request_with_variables(&query, None, Some("Read"))
                .unwrap_err()
                .to_string(),
            format!("parse error: {expected}")
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.request.operation_routing")]
fn nested_cycle_is_checked_before_a_cached_spread() {
    let document = parse_document("{ ...A }").unwrap();
    let Definition::Operation(OperationDefinition::SelectionSet(selections)) =
        &document.definitions[0]
    else {
        panic!("expected selections")
    };
    let mut collector = SelectionCollector::default();
    collector.expanded.insert("A".into());
    let mut visiting = FragmentPath::new(QueryLimits::default());
    visiting.insert("A".into());
    let error = collector
        .collect(selections, None, &FragmentMap::new(), &mut visiting)
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("circular fragment reference detected: 'A'"));
    assert_eq!(collector.selections_visited, 1);
}
