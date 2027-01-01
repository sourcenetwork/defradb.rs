//! Parity and spec-compliance unit tests for the native GraphQL introspection executor.

use std::sync::Arc;

use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::{json, Value as JsonValue};

use super::executor::{leaf_collect_calls, reset_leaf_collect_calls};
use super::schema_builder::IntrospectionSchema;
use super::schema_model::{
    EnumDef, EnumValueDef, FieldDef, InputObjectDef, InputValueDef, ObjectDef, TypeRef,
};
use super::{build_introspection_schema, execute_against};

fn user_schema() -> Arc<IntrospectionSchema> {
    let collection = CollectionVersion::new(
        "User",
        "v1",
        "user",
        vec![
            FieldDescription::new(
                "1",
                "name",
                FieldKind::Scalar(ScalarKind::NillableString),
                CType::LwwRegister,
            ),
            FieldDescription::new(
                "2",
                "age",
                FieldKind::Scalar(ScalarKind::Int),
                CType::LwwRegister,
            ),
        ],
    );
    build_introspection_schema(&[Arc::new(collection)]).unwrap()
}

#[test]
fn fragments_aliases_directives_and_defaults_execute_per_spec() {
    let schema = user_schema();
    let query = r#"
        query Inspect($typeName: String = "User", $skipDesc: Boolean = true, $incArgs: Boolean = false) {
            __typename
            userType: __type(name: $typeName) {
                __typename
                ...TypeBasics
                ... on __Type {
                    fields {
                        name
                        description @skip(if: $skipDesc)
                        args @include(if: $incArgs) { name }
                    }
                }
            }
            missing: __type(name: "DoesNotExist") { name }
        }
        fragment TypeBasics on __Type {
            kind
            name
            interfaces { name }
            possibleTypes { name }
            enumValues { name }
            inputFields { name }
        }
    "#;

    let data = execute_against(&schema, query).unwrap();
    assert_eq!(data["__typename"], "Query");
    assert_eq!(data["missing"], JsonValue::Null);
    assert_eq!(data["userType"]["__typename"], "__Type");
    assert_eq!(data["userType"]["kind"], "OBJECT");
    assert_eq!(data["userType"]["name"], "User");
    assert_eq!(data["userType"]["interfaces"], json!([]));
    assert_eq!(data["userType"]["possibleTypes"], JsonValue::Null);
    assert_eq!(data["userType"]["enumValues"], JsonValue::Null);
    assert_eq!(data["userType"]["inputFields"], JsonValue::Null);
    let fields = data["userType"]["fields"].as_array().unwrap();
    assert!(fields.iter().all(|f| f.get("description").is_none()));
    assert!(fields.iter().all(|f| f.get("args").is_none()));
}

#[test]
fn schema_description_and_meta_type_shapes_match_async_graphql_7_2_1() {
    let schema = user_schema();
    let data = execute_against(
        &schema,
        r#"{
            __schema {
                description
                directives { name args { name description defaultValue } }
            }
            schemaMeta: __type(name: "__Schema") {
                description
                fields { name description type { kind name ofType { kind name } } }
            }
            typeMeta: __type(name: "__Type") {
                description
                fields { name args { name type { kind ofType { kind name } } defaultValue } }
            }
            directiveMeta: __type(name: "__Directive") {
                fields { name }
            }
            kindMeta: __type(name: "__TypeKind") {
                enumValues { name description }
            }
            inputValueMeta: __type(name: "__InputValue") {
                fields { name description }
            }
            stringScalar: __type(name: "String") { description }
        }"#,
    )
    .unwrap();

    assert_eq!(
        data["__schema"]["description"],
        "A GraphQL Schema defines the capabilities of a GraphQL server. It exposes all available types and directives on the server, as well as the entry points for query, mutation, and subscription operations."
    );

    let schema_fields = data["schemaMeta"]["fields"].as_array().unwrap();
    let schema_desc_field = schema_fields
        .iter()
        .find(|f| f["name"] == "description")
        .unwrap();
    assert_eq!(
        schema_desc_field["description"],
        "description of __Schema for newer graphiql introspection schema\nrequirements"
    );
    assert_eq!(schema_desc_field["type"]["kind"], "NON_NULL");
    assert_eq!(schema_desc_field["type"]["ofType"]["name"], "String");

    let type_field_names: Vec<&str> = data["typeMeta"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        type_field_names,
        vec![
            "kind",
            "name",
            "description",
            "fields",
            "interfaces",
            "possibleTypes",
            "enumValues",
            "inputFields",
            "ofType",
            "specifiedByURL",
            "isOneOf",
        ]
    );

    let fields_field = data["typeMeta"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "fields")
        .unwrap();
    let inc_dep = &fields_field["args"][0];
    assert_eq!(inc_dep["name"], "includeDeprecated");
    assert_eq!(inc_dep["type"]["kind"], "NON_NULL");
    assert_eq!(inc_dep["type"]["ofType"]["name"], "Boolean");
    assert_eq!(inc_dep["defaultValue"], "false");

    let directive_field_names: Vec<&str> = data["directiveMeta"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        directive_field_names,
        vec!["name", "description", "locations", "args", "isRepeatable"]
    );

    let iface_kind = data["kindMeta"]["enumValues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "INTERFACE")
        .unwrap();
    assert_eq!(
        iface_kind["description"],
        "Indicates this type is an interface. `fields` and `possibleTypes` are\nvalid fields."
    );

    let deprecated_dir = data["__schema"]["directives"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "deprecated")
        .unwrap();
    assert_eq!(
        deprecated_dir["args"][0]["description"],
        "A reason for why it is deprecated, formatted using Markdown syntax"
    );

    let default_val_field = data["inputValueMeta"]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "defaultValue")
        .unwrap();
    assert_eq!(default_val_field["description"], JsonValue::Null);

    assert_eq!(
        data["stringScalar"]["description"],
        "The `String` scalar type represents textual data, represented as UTF-8\ncharacter sequences. The String type is most often used by GraphQL to\nrepresent free-form human-readable text."
    );
}

#[test]
fn deprecated_filtering_works() {
    let mut dep_field = FieldDef::new("legacy", TypeRef::named("String"));
    dep_field.is_deprecated = true;
    dep_field.deprecation_reason = Some("Use modern".to_string());

    let mut dep_enum = EnumValueDef::new("OLD");
    dep_enum.is_deprecated = true;
    dep_enum.deprecation_reason = Some("Replaced".to_string());

    let item_obj = ObjectDef::new("Item")
        .field(FieldDef::new("id", TypeRef::named_nn("ID")))
        .field(dep_field);

    let status_enum = EnumDef::new("Status")
        .item(EnumValueDef::new("ACTIVE"))
        .item(dep_enum);

    let filter_input = InputObjectDef::new("Filter")
        .field(InputValueDef::new("status", TypeRef::named("Status")).default_value("ACTIVE"));

    let query_obj = ObjectDef::new("Query").field(
        FieldDef::new("item", TypeRef::named("Item"))
            .argument(InputValueDef::new("filter", TypeRef::named("Filter"))),
    );

    let schema = IntrospectionSchema::build("Query", None, None)
        .register(query_obj)
        .register(item_obj)
        .register(status_enum)
        .register(filter_input)
        .finish()
        .unwrap();

    let query = r#"{
        itemDefault: __type(name: "Item") {
            fields { name }
            interfaces { name }
        }
        itemAll: __type(name: "Item") {
            fields(includeDeprecated: true) { name isDeprecated deprecationReason }
        }
        statusDefault: __type(name: "Status") {
            enumValues { name }
        }
        statusAll: __type(name: "Status") {
            enumValues(includeDeprecated: true) { name isDeprecated deprecationReason }
        }
        input: __type(name: "Filter") {
            isOneOf
            inputFields { name defaultValue }
        }
    }"#;

    let data = execute_against(&schema, query).unwrap();
    assert_eq!(data["itemDefault"]["fields"], json!([{ "name": "id" }]));
    assert_eq!(data["itemDefault"]["interfaces"], json!([]));
    assert_eq!(
        data["itemAll"]["fields"],
        json!([
            { "name": "id", "isDeprecated": false, "deprecationReason": null },
            { "name": "legacy", "isDeprecated": true, "deprecationReason": "Use modern" },
        ])
    );
    assert_eq!(
        data["statusDefault"]["enumValues"],
        json!([{ "name": "ACTIVE" }])
    );
    assert_eq!(
        data["statusAll"]["enumValues"],
        json!([
            { "name": "ACTIVE", "isDeprecated": false, "deprecationReason": null },
            { "name": "OLD", "isDeprecated": true, "deprecationReason": "Replaced" },
        ])
    );
    assert_eq!(data["input"]["isOneOf"], false);
    assert_eq!(
        data["input"]["inputFields"],
        json!([{ "name": "status", "defaultValue": "ACTIVE" }])
    );
}

#[test]
fn invalid_introspection_queries_return_errors() {
    let schema = user_schema();
    for bad in [
        "{ __type { name } }",
        "{ __type(name: 123) { name } }",
        "{ __type(name: Query) { name } }",
        "{ __type(name: \"User\", extra: 1) { name } }",
        "{ __type(name: \"Missing\") { unknownField } }",
        "{ t: __type(name: \"Query\") { name } t: __type(name: \"User\") { kind } }",
        "{ __schema { nope } }",
        "{ __schema { nope @skip(if: true) } }",
        "{ __schema(extra: 1) { queryType { name } } }",
        "{ __type(name: \"User\") { bogus } }",
        "{ __type(name: \"User\") { a: name a: kind } }",
        "{ __type(name: \"User\") { fields(unknownArg: true) { name } } }",
        "{ __type(name: \"User\") { fields(includeDeprecated: null) { name } } }",
        "{ __typename { sub } }",
        "{ __typename User(limit: \"abc\") { name } }",
        "{ __typename User(filter: { bogus: 1 }) { name } }",
        "{ __typename _jsonConflicts { path } }",
        "{ __typename _documentArrivals(collection: \"User\") { head } }",
        "query Q($x: Int) { __typename }",
        "{ __typename } fragment Unused on Query { __typename }",
        "{ __type(name: \"User\") { ...F } } fragment F on Query { __typename }",
        "{ __type(name: \"User\") { ... on Query { __typename } } }",
        "{ __schema }",
        "{ ...MissingFrag }",
        "{ __type(name: \"User\") { ... on NoSuchType { name } } }",
        "{ __type(name: \"User\") { name @unknownDir } }",
        "{ __type(name: \"User\") { name @skip(if: true, extra: 1) } }",
        "query A { __typename } query B { __typename }",
        "query Q { __typename } query Q { __typename }",
        "query($x: String!) { __type(name: $x) { name } }",
        "{ __schema { types { name @skip(if: 42) } } }",
    ] {
        assert!(
            execute_against(&schema, bad).is_err(),
            "expected error for: {bad}"
        );
    }
}

#[test]
fn diamond_fragment_dag_validates_in_linear_time() {
    let schema = user_schema();

    // 30-level acyclic diamond DAG (2^30 paths if unmemoized), within the 32-level limit.
    let mut within_limit = String::from("{ __typename ...F0 }");
    for i in 0..29 {
        within_limit.push_str(&format!(
            " fragment F{i} on Query {{ ...F{} ...F{} }}",
            i + 1,
            i + 1
        ));
    }
    within_limit.push_str(" fragment F29 on Query { __typename }");
    let data = execute_against(&schema, &within_limit)
        .expect("30-level diamond DAG within depth limit must succeed quickly");
    assert_eq!(data, json!({ "__typename": "Query" }));

    // 33-level acyclic diamond DAG exceeds MAX_INTROSPECTION_DEPTH (32) and must fail quickly.
    let mut over_limit = String::from("{ __typename ...F0 }");
    for i in 0..33 {
        over_limit.push_str(&format!(
            " fragment F{i} on Query {{ ...F{} ...F{} }}",
            i + 1,
            i + 1
        ));
    }
    over_limit.push_str(" fragment F33 on Query { __typename }");
    let err = execute_against(&schema, &over_limit)
        .expect_err("33-level diamond DAG must fail depth limit");
    assert!(
        err.to_string().contains("nested too deep"),
        "unexpected error: {err}"
    );
}

#[test]
fn identical_aliased_fields_merge_selection_sets() {
    let schema = user_schema();
    let query = r#"{
        t: __type(name: "User") { name }
        t: __type(name: "User") { kind }
    }"#;
    let data = execute_against(&schema, query).unwrap();
    assert_eq!(data, json!({ "t": { "name": "User", "kind": "OBJECT" } }));
}

#[test]
fn deeply_nested_queries_and_fragment_chains_are_rejected() {
    let schema = user_schema();

    let mut deep_query = String::from("{ __type(name: \"User\") { ");
    for _ in 0..35 {
        deep_query.push_str("ofType { ");
    }
    deep_query.push_str("name");
    for _ in 0..36 {
        deep_query.push_str(" }");
    }
    deep_query.push_str(" }");
    let err = execute_against(&schema, &deep_query).expect_err("deeply nested query must fail");
    assert!(
        err.to_string().contains("nested too deep"),
        "unexpected error: {err}"
    );

    let mut frag_query = String::from("{ __type(name: \"User\") { ...F0 } }");
    for i in 0..40 {
        frag_query.push_str(&format!(" fragment F{i} on __Type {{ ...F{} }}", i + 1));
    }
    frag_query.push_str(" fragment F40 on __Type { name }");
    let err = execute_against(&schema, &frag_query).expect_err("deep fragment chain must fail");
    assert!(
        err.to_string().contains("nested too deep"),
        "unexpected error: {err}"
    );
}

#[test]
fn duplicate_names_in_builders_keep_last_without_duplication() {
    let obj = ObjectDef::new("Query")
        .field(FieldDef::new("a", TypeRef::named("Int")))
        .field(FieldDef::new("a", TypeRef::named("String")));
    let schema = IntrospectionSchema::build("Query", None, None)
        .register(obj)
        .finish()
        .unwrap();
    let data = execute_against(
        &schema,
        r#"{ __type(name: "Query") { fields { name type { name } } } }"#,
    )
    .unwrap();
    assert_eq!(
        data["__type"]["fields"],
        json!([{ "name": "a", "type": { "name": "String" } }])
    );
}

#[test]
fn empty_operation_name_keeps_main_behavior_for_get_and_ccip() {
    for query in ["{ __typename }", "query Q { __typename }"] {
        let parsed =
            crate::query_parse::parse_request_with_variables(query, None, Some("")).unwrap();
        assert!(
            matches!(
                parsed,
                crate::query_parse::ParsedOperation::Introspection { .. }
            ),
            "empty operationName must still route to introspection: {parsed:?}"
        );
    }
}

#[test]
fn builtin_introspection_types_and_directives_present() {
    let schema = user_schema();
    let data = execute_against(
        &schema,
        r#"{
            __schema {
                types { name kind }
                directives { name locations args { name defaultValue } }
            }
        }"#,
    )
    .unwrap();

    let type_names: Vec<&str> = data["__schema"]["types"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for required in [
        "__Schema",
        "__Type",
        "__TypeKind",
        "__Field",
        "__InputValue",
        "__EnumValue",
        "__Directive",
        "__DirectiveLocation",
        "Boolean",
        "Float",
        "ID",
        "Int",
        "String",
    ] {
        assert!(
            type_names.contains(&required),
            "missing built-in type {required}"
        );
    }

    let dir_names: Vec<&str> = data["__schema"]["directives"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    for required in ["deprecated", "include", "oneOf", "skip", "specifiedBy"] {
        assert!(
            dir_names.contains(&required),
            "missing built-in directive {required}"
        );
    }
}

fn execute_via_production_path(
    schema: &IntrospectionSchema,
    query: &str,
) -> crate::Result<JsonValue> {
    let doc = crate::query_parse::parse_document(query)?;
    crate::query_parse::variable_positions::check(&doc, schema)?;
    let parsed = crate::query_parse::parse_request_with_variables(query, None, None)?;
    let crate::query_parse::ParsedOperation::Introspection {
        query,
        variables,
        operation_name,
    } = parsed
    else {
        panic!("expected introspection route for: {query}");
    };
    super::executor::execute_introspection_query(
        schema,
        &query,
        variables.as_ref(),
        operation_name.as_deref(),
    )
}

#[test]
fn variable_default_values_validate_against_declared_types() {
    let schema = user_schema();

    for (query, expected) in [
        (
            r#"query Q($x: Int = "abc") { __typename User(limit: $x) { name } }"#,
            r#"Invalid default value for argument: "x", expected type "Int""#,
        ),
        (
            r#"query Q($x: Int = "abc") { __typename }"#,
            r#"Invalid default value for argument: "x", expected type "Int""#,
        ),
        (
            r#"query Q($name: String = User) { __type(name: $name) { name } }"#,
            r#"Invalid default value for argument: "name", expected type "String""#,
        ),
        (
            r#"query Q($x: Int! = null) { __typename User(limit: $x) { name } }"#,
            r#"Invalid default value for argument: "x", expected type "Int!""#,
        ),
        (
            r#"query Q($f: UserFilterArg = { name: { _eq: 123 } }) { __typename User(filter: $f) { name } }"#,
            r#"Invalid default value for argument: "f.name._eq", expected type "String""#,
        ),
    ] {
        let err = execute_via_production_path(&schema, query)
            .expect_err(&format!("expected error for: {query}"));
        assert!(
            err.to_string().contains(expected),
            "query `{query}` gave `{err}`, expected substring `{expected}`"
        );
    }

    for var_in_default in [
        r#"query Q($a: Int = 1, $b: Int = $a) { __typename User(limit: $b) { name } }"#,
        r#"query Q($j: JSON = { tag: $a }) { __typename User(filter: { _alias: $j }) { name } }"#,
    ] {
        assert!(
            execute_via_production_path(&schema, var_in_default).is_err(),
            "variable reference in default value must fail: {var_in_default}"
        );
    }

    for valid in [
        r#"query Q($x: Int = 5) { __typename User(limit: $x) { name } }"#,
        r#"query Q($ord: Ordering = ASC) { __typename User(order: { name: $ord }) { name } }"#,
    ] {
        let data = execute_via_production_path(&schema, valid)
            .unwrap_or_else(|err| panic!("expected success for `{valid}`, got: {err}"));
        assert_eq!(data, json!({ "__typename": "Query", "User": [] }));
    }
}

#[test]
fn directives_validated_on_operations_fragments_and_duplicates() {
    let schema = user_schema();

    for (query, expected) in [
        (
            r#"query @unknownDir { __typename }"#,
            r#"Unknown directive "unknownDir""#,
        ),
        (
            r#"query @skip(if: false) { __typename }"#,
            r#"Directive "skip" may not be used on "QUERY""#,
        ),
        (
            r#"mutation @skip(if: false) { create_User(input: {}) { name } }"#,
            r#"Directive "skip" may not be used on "MUTATION""#,
        ),
        (
            r#"subscription @skip(if: false) { User { name } }"#,
            r#"Directive "skip" may not be used on "SUBSCRIPTION""#,
        ),
        (
            r#"{ __typename ...F } fragment F on Query @unknownDir { __typename }"#,
            r#"Unknown directive "unknownDir""#,
        ),
        (
            r#"{ __typename ...F } fragment F on Query @skip(if: false) { __typename }"#,
            r#"Directive "skip" may not be used on "FRAGMENT_DEFINITION""#,
        ),
        (
            r#"{ __typename User @skip(if: false) @skip(if: false) { name } }"#,
            r#"Duplicate directive "skip""#,
        ),
        (
            r#"{ __typename ... on Query @skip(if: false) @skip(if: false) { __typename } }"#,
            r#"Duplicate directive "skip""#,
        ),
        (
            r#"{ __typename ...F @include(if: true) @include(if: true) } fragment F on Query { __typename }"#,
            r#"Duplicate directive "include""#,
        ),
        (
            r#"{ __typename User @deprecated { name } }"#,
            r#"Directive "deprecated" may not be used on "FIELD""#,
        ),
    ] {
        let err =
            execute_against(&schema, query).expect_err(&format!("expected error for: {query}"));
        assert!(
            err.to_string().contains(expected),
            "query `{query}` gave `{err}`, expected substring `{expected}`"
        );
    }

    let ok = execute_via_production_path(
        &schema,
        r#"{ __typename User @skip(if: false) @include(if: true) { name } }"#,
    )
    .expect("distinct @skip and @include on one field must pass");
    assert_eq!(ok, json!({ "__typename": "Query", "User": [] }));
}

#[test]
fn variables_inside_custom_scalars_are_tracked_and_typed() {
    let schema = user_schema();

    let ok = execute_via_production_path(
        &schema,
        r#"query Q($v: String = "x") { __typename User(filter: { _alias: { tag: $v } }) { name } }"#,
    )
    .expect("variable inside JSON custom scalar must count as used");
    assert_eq!(ok, json!({ "__typename": "Query", "User": [] }));

    let nested_ok = execute_via_production_path(
        &schema,
        r#"query Q($v: String = "x") { __typename User(filter: { _alias: { tags: [[{ deep: $v }]] } }) { name } }"#,
    )
    .expect("nested variable inside JSON custom scalar list/object must count as used");
    assert_eq!(nested_ok, json!({ "__typename": "Query", "User": [] }));

    for (query, expected) in [
        (
            r#"{ __typename User(filter: { _alias: { tag: $nope } }) { name } }"#,
            r#"Variable "$nope" is not defined"#,
        ),
        (
            r#"query Q($x: NoSuch) { __typename User(filter: { _alias: { tag: $x } }) { name } }"#,
            r#"Unknown type "NoSuch""#,
        ),
        (
            r#"query Q($x: User) { __typename User(filter: { _alias: { tag: $x } }) { name } }"#,
            r#"Variable "x" cannot be of non-input type "User""#,
        ),
    ] {
        let err = execute_via_production_path(&schema, query)
            .expect_err(&format!("expected error for: {query}"));
        assert!(
            err.to_string().contains(expected),
            "query `{query}` gave `{err}`, expected substring `{expected}`"
        );
    }
}

#[test]
fn error_messages_match_async_graphql_parity() {
    let schema = user_schema();

    let named_unused = execute_against(&schema, "query Q($x: Int) { __typename }")
        .expect_err("unused var in named op");
    assert!(
        named_unused
            .to_string()
            .contains(r#"Variable "$x" is not used by operation "Q"."#),
        "unexpected error: {named_unused}"
    );

    let anon_unused = execute_against(&schema, "query($x: Int) { __typename }")
        .expect_err("unused var in anonymous op");
    assert!(
        anon_unused
            .to_string()
            .contains(r#"Variable "$x" is not used."#),
        "unexpected error: {anon_unused}"
    );
    assert!(
        !anon_unused.to_string().contains("by operation"),
        "anonymous op must not name an operation: {anon_unused}"
    );

    let nested_arg = execute_against(
        &schema,
        r#"{ __typename User(filter: { name: { _eq: 123 } }) { name } }"#,
    )
    .expect_err("nested arg type mismatch");
    assert!(
        nested_arg
            .to_string()
            .contains(r#"Invalid value for argument "filter.name._eq", expected type "String""#),
        "unexpected error: {nested_arg}"
    );

    let missing_required =
        execute_against(&schema, "{ __type { name } }").expect_err("missing required arg");
    assert!(
        missing_required
            .to_string()
            .contains("is required but not provided"),
        "unexpected error: {missing_required}"
    );
}

#[test]
fn stricter_spec_correct_input_rejections_hold() {
    let collection = CollectionVersion::new(
        "Item",
        "v1",
        "item",
        vec![
            FieldDescription::new(
                "1",
                "name",
                FieldKind::Scalar(ScalarKind::String),
                CType::LwwRegister,
            ),
            FieldDescription::new(
                "2",
                "score32",
                FieldKind::Scalar(ScalarKind::Float32),
                CType::LwwRegister,
            ),
            FieldDescription::new(
                "3",
                "score64",
                FieldKind::Scalar(ScalarKind::Float64),
                CType::LwwRegister,
            ),
        ],
    );
    let schema = build_introspection_schema(&[Arc::new(collection)]).unwrap();

    for (query, expected) in [
        (
            r#"{ __typename Item(order: { name: "ASC" }) { name } }"#,
            r#"Invalid value for argument "order.name", expected type "Ordering""#,
        ),
        (
            r#"{ __typename Item(filter: "abc") { name } }"#,
            r#"Invalid value for argument "filter", expected type "ItemFilterArg""#,
        ),
        (
            r#"{ __typename Item(filter: { score32: { _eq: "abc" } }) { name } }"#,
            r#"Invalid value for argument "filter.score32._eq", expected type "Float32""#,
        ),
        (
            r#"{ __typename Item(filter: { score64: { _eq: "abc" } }) { name } }"#,
            r#"Invalid value for argument "filter.score64._eq", expected type "Float64""#,
        ),
    ] {
        let err = execute_via_production_path(&schema, query)
            .expect_err(&format!("expected spec-correct rejection for: {query}"));
        assert!(
            err.to_string().contains(expected),
            "query `{query}` gave `{err}`, expected substring `{expected}`"
        );
    }
}

#[test]
fn deep_fragment_chain_rejects_without_stack_overflow() {
    let schema = user_schema();
    let mut query = String::from("{ __typename ...F0 }");
    for i in 0..2000 {
        query.push_str(&format!(" fragment F{i} on Query {{ ...F{} }}", i + 1));
    }
    query.push_str(" fragment F2000 on Query { __typename }");
    let err = execute_against(&schema, &query).expect_err("2000-fragment chain must fail depth");
    assert!(
        err.to_string().contains("nested too deep"),
        "unexpected error: {err}"
    );
}

#[test]
fn overlapping_field_conflicts_are_caught_statically() {
    let schema = user_schema();
    for query in [
        r#"{ __type(name: "Query") { x: name x: kind @skip(if: true) } }"#,
        r#"{ __type(name: "Nope") { a: name a: kind } }"#,
        r#"{ __typename User { a: name a: age } }"#,
        r#"{ __type(name: "String") { fields { a: name a: description } } }"#,
        r#"{ a: __typename @skip(if: true) a: __schema { description } }"#,
        r#"{ t: __type(name: "Query") { name } t: __type(name: "String") @skip(if: true) { name } }"#,
        r#"{ a: __type(name: "User") { x: name } a: __type(name: "User") { x: kind } }"#,
    ] {
        let err = execute_against(&schema, query)
            .expect_err(&format!("expected alias conflict for: {query}"));
        assert!(
            err.to_string().contains("conflict"),
            "query `{query}` gave `{err}`, expected conflict error"
        );
    }
}

#[test]
fn invisible_registered_scalars_work_for_variables_and_hide_from_introspection() {
    let schema = user_schema();

    let ok = execute_via_production_path(
        &schema,
        r#"query Q($v: Float32 = 1.5) { __typename User(filter: { _alias: { tag: $v } }) { name } }"#,
    )
    .expect("registered Float32 scalar must be valid in variable declarations");
    assert_eq!(ok, json!({ "__typename": "Query", "User": [] }));

    let hidden = execute_against(&schema, r#"{ __type(name: "Float32") { name } }"#).unwrap();
    assert_eq!(hidden, json!({ "__type": null }));
}

#[test]
fn a_blob_is_an_output_object_that_no_variable_can_have() {
    let error = execute_via_production_path(
        &user_schema(),
        r#"query Q($v: Blob = "abc") { __typename User(filter: { _alias: { tag: $v } }) { name } }"#,
    )
    .expect_err("Blob is no input type");
    assert!(
        error
            .to_string()
            .contains(r#"Variable "v" cannot be of non-input type "Blob""#),
        "{error}"
    );
}

#[test]
fn mixed_introspection_and_root_aggregates_return_null() {
    let schema = user_schema();
    let data = execute_via_production_path(&schema, "{ __typename COUNT(User: {}) }")
        .expect("mixed introspection + COUNT must match async-graphql 7.2.1");
    assert_eq!(data, json!({ "__typename": "Query", "COUNT": null }));
}

#[test]
fn schema_builder_rejects_non_output_field_and_non_input_arg_types() {
    let bad_output = IntrospectionSchema::build("Query", None, None)
        .register(
            InputObjectDef::new("OnlyInput").field(InputValueDef::new("x", TypeRef::named("Int"))),
        )
        .register(ObjectDef::new("Query").field(FieldDef::new("bad", TypeRef::named("OnlyInput"))))
        .finish();
    assert!(bad_output
        .expect_err("object field returning InputObject must fail")
        .to_string()
        .contains("non-output type"));

    let bad_arg = IntrospectionSchema::build("Query", None, None)
        .register(ObjectDef::new("OnlyOutput").field(FieldDef::new("id", TypeRef::named("ID"))))
        .register(
            ObjectDef::new("Query").field(
                FieldDef::new("ok", TypeRef::named("String"))
                    .argument(InputValueDef::new("arg", TypeRef::named("OnlyOutput"))),
            ),
        )
        .finish();
    assert!(bad_arg
        .expect_err("field argument taking Object must fail")
        .to_string()
        .contains("non-input type"));
}

#[test]
fn nullable_variable_permitted_for_non_null_argument_with_default_on_production_path() {
    let schema = user_schema();

    let data = execute_via_production_path(
        &schema,
        r#"query IntrospectionQuery($inc: Boolean) { __type(name: "User") { fields(includeDeprecated: $inc) { name } } }"#,
    )
    .expect("omitted nullable variable must fall back to includeDeprecated default false");
    assert!(data["__type"]["fields"].is_array());

    let explicit_null = execute_via_production_path(
        &schema,
        r#"query IntrospectionQuery($inc: Boolean = null) { __type(name: "User") { fields(includeDeprecated: $inc) { name } } }"#,
    )
    .expect_err("explicit null default variable for non-null argument must fail validation");
    assert!(
        explicit_null.to_string().contains(
            r#"Invalid value for argument "includeDeprecated", expected type "Boolean!""#
        ),
        "unexpected error: {explicit_null}"
    );
}

#[test]
fn aliased_field_level_fragment_diamond_validates_without_exponential_blowup() {
    let schema = user_schema();

    let mut query = String::from("{ __type(name: \"User\") { ...F0 } }");
    for i in 0..14 {
        query.push_str(&format!(
            " fragment F{i} on __Type {{ a: ofType {{ ...F{next} }} b: ofType {{ ...F{next} }} c: ofType {{ ...F{next} }} d: ofType {{ ...F{next} }} }}",
            next = i + 1
        ));
    }
    query.push_str(" fragment F14 on __Type { name }");

    let data = execute_against(&schema, &query)
        .expect("15-level 4-way aliased fragment diamond within depth limit must validate rapidly");
    assert_eq!(
        data["__type"],
        json!({ "a": null, "b": null, "c": null, "d": null })
    );
}

fn build_per_origin_gxy_fragment_dag(depth: usize, conflict_leaf: bool) -> String {
    let mut query = String::from("{ __type(name: \"User\") { ...G0 } }");
    for j in 0..depth {
        let next = j + 1;
        query.push_str(&format!(
            " fragment G{j} on __Type {{ a: ofType {{ ...G{next} }} b: ofType {{ ...G{next} ...X{next}_{next} }} c: ofType {{ ...G{next} ...Y{next}_{next} }} d: ofType {{ ...G{next} ...X{next}_{next} ...Y{next}_{next} }} }}"
        ));
    }
    for origin in 1..=depth {
        for j in origin..depth {
            let next = j + 1;
            query.push_str(&format!(
                " fragment X{origin}_{j} on __Type {{ a: ofType {{ ...X{origin}_{next} }} b: ofType {{ ...X{origin}_{next} }} c: ofType {{ ...X{origin}_{next} }} d: ofType {{ ...X{origin}_{next} }} }}"
            ));
            query.push_str(&format!(
                " fragment Y{origin}_{j} on __Type {{ a: ofType {{ ...Y{origin}_{next} }} b: ofType {{ ...Y{origin}_{next} }} c: ofType {{ ...Y{origin}_{next} }} d: ofType {{ ...Y{origin}_{next} }} }}"
            ));
        }
        if conflict_leaf && origin == 1 {
            query.push_str(&format!(
                " fragment X{origin}_{depth} on __Type {{ leaf: kind }} fragment Y{origin}_{depth} on __Type {{ description }}"
            ));
        } else {
            query.push_str(&format!(
                " fragment X{origin}_{depth} on __Type {{ kind }} fragment Y{origin}_{depth} on __Type {{ description }}"
            ));
        }
    }
    if conflict_leaf {
        query.push_str(&format!(" fragment G{depth} on __Type {{ leaf: name }}"));
    } else {
        query.push_str(&format!(" fragment G{depth} on __Type {{ name }}"));
    }
    query
}

#[test]
fn depth_14_gxy_aliased_fragment_dag_validates_in_polynomial_time() {
    let schema = user_schema();

    let valid = build_per_origin_gxy_fragment_dag(14, false);
    let data = execute_via_production_path(&schema, &valid).expect(
        "depth-14 per-origin 4-way G/X/Y aliased fragment DAG must succeed without exponential blowup",
    );
    assert_eq!(
        data["__type"],
        json!({ "a": null, "b": null, "c": null, "d": null })
    );

    let conflicting = build_per_origin_gxy_fragment_dag(14, true);
    let err = execute_via_production_path(&schema, &conflicting)
        .expect_err("depth-14 per-origin 4-way G/X/Y DAG with conflicting leaf aliases must fail");
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );
}

#[test]
fn transitive_and_cross_fragment_overlapping_conflicts_are_caught() {
    let schema = user_schema();

    for query in [
        r#"{
            a: __type(name: "User") { x: name }
            a: __type(name: "User") { y: kind }
            a: __type(name: "User") { x: description }
        }"#,
        r#"{
            a: __type(name: "User") { ...F1 }
            a: __type(name: "User") { ...F2 }
        }
        fragment F1 on __Type { b: ofType { ...F3 } }
        fragment F2 on __Type { b: ofType { ...F4 } }
        fragment F3 on __Type { x: name }
        fragment F4 on __Type { x: kind }"#,
        r#"{
            __type(name: "User") { ...F1 ...F2 }
        }
        fragment F1 on __Type { ...F3 }
        fragment F2 on __Type { x: kind }
        fragment F3 on __Type { x: name }"#,
        r#"{
            t: __type(name: "User") { ...F1 }
            t: __type(name: "User") { ...F2 }
        }
        fragment F1 on __Type { x: name }
        fragment F2 on __Type { x: kind }"#,
        r#"{
            t: __type(name: "User") { ...F1 }
            t: __type(name: "User") { o: ofType { x: kind } }
        }
        fragment F1 on __Type { ...F2 }
        fragment F2 on __Type { o: ofType { x: name } }"#,
    ] {
        let err =
            execute_against(&schema, query).expect_err(&format!("expected conflict for: {query}"));
        assert!(
            err.to_string().contains("conflict"),
            "query `{query}` gave `{err}`, expected conflict error"
        );
    }
}

#[test]
fn repeated_identical_leaf_fields_validate_in_linear_time_and_memory() {
    let schema = user_schema();
    let mut query = String::from("{ __type(name: \"User\") {");
    for _ in 0..5000 {
        query.push_str(" name");
    }
    query.push_str(" } }");

    let data = execute_against(&schema, &query)
        .expect("5000 repeated identical leaf fields must validate linearly");
    assert_eq!(data, json!({ "__type": { "name": "User" } }));
}

#[test]
fn repeated_identical_composite_fields_validate_in_linear_time_and_memory() {
    let schema = user_schema();

    let mut identical = String::from("{");
    for _ in 0..5000 {
        identical.push_str(" t: __type(name: \"User\") { name }");
    }
    identical.push_str(" }");
    let data = execute_via_production_path(&schema, &identical)
        .expect("5000 repeated identical composite fields must validate linearly");
    assert_eq!(data, json!({ "t": { "name": "User" } }));

    let mut distinct = String::from("{");
    for i in 0..5000 {
        distinct.push_str(&format!(" t: __type(name: \"User\") {{ a{i}: name }}"));
    }
    distinct.push_str(" }");
    let data = execute_via_production_path(&schema, &distinct)
        .expect("5000 distinct composite duplicates under one alias must merge linearly");
    assert_eq!(data["t"]["a0"], "User");
    assert_eq!(data["t"]["a4999"], "User");

    let mut distinct_conflict = String::from("{");
    for i in 0..5000 {
        distinct_conflict.push_str(&format!(" t: __type(name: \"User\") {{ a{i}: name }}"));
    }
    distinct_conflict.push_str(" t: __type(name: \"User\") { a0: kind } }");
    let err = execute_via_production_path(&schema, &distinct_conflict)
        .expect_err("nested conflict inside merged distinct composite duplicates must fail");
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );

    let mut cross_frag = String::from("{ __typename ...F");
    for i in 0..2000 {
        cross_frag.push_str(&format!(" t: __type(name: \"User\") {{ a{i}: name }}"));
    }
    cross_frag.push_str(" } fragment F on Query {");
    for i in 0..2000 {
        cross_frag.push_str(&format!(" t: __type(name: \"User\") {{ b{i}: name }}"));
    }
    cross_frag.push_str(" }");
    let data = execute_via_production_path(&schema, &cross_frag)
        .expect("distinct composite buckets across a fragment boundary must merge linearly");
    assert_eq!(data["t"]["a0"], "User");
    assert_eq!(data["t"]["b1999"], "User");

    let mut leaf_frags = String::from("{");
    for i in 0..2000 {
        leaf_frags.push_str(&format!(" t: __type(name: \"User\") {{ ...F{i} }}"));
    }
    leaf_frags.push_str(" }");
    for i in 0..2000 {
        leaf_frags.push_str(&format!(" fragment F{i} on __Type {{ a{i}: name }}"));
    }
    let data = execute_via_production_path(&schema, &leaf_frags).expect(
        "2000 distinct leaf-only fragments inside merged composite bucket must validate linearly",
    );
    assert_eq!(data["t"]["a0"], "User");
    assert_eq!(data["t"]["a1999"], "User");

    let mut cross_leaf_frags = String::from("{ t: __type(name: \"User\") {");
    for i in 0..2000 {
        cross_leaf_frags.push_str(&format!(" ...F{i}"));
    }
    cross_leaf_frags.push_str(" } t: __type(name: \"User\") {");
    for i in 0..2000 {
        cross_leaf_frags.push_str(&format!(" ...G{i}"));
    }
    cross_leaf_frags.push_str(" } }");
    for i in 0..2000 {
        cross_leaf_frags.push_str(&format!(
            " fragment F{i} on __Type {{ a{i}: name }} fragment G{i} on __Type {{ b{i}: name }}"
        ));
    }
    let data = execute_via_production_path(&schema, &cross_leaf_frags)
        .expect("2000x2000 cross-set leaf-only fragment spreads must validate linearly");
    assert_eq!(data["t"]["a0"], "User");
    assert_eq!(data["t"]["b1999"], "User");
}

fn build_multi_subset_bucket_fragment_dag(depth: usize, conflict_leaf: bool) -> String {
    let mut query = String::from("{ __type(name: \"User\") { ...F0 } }");
    for j in 0..(depth - 1) {
        let next = j + 1;
        let skip = j + 2;
        query.push_str(&format!(" fragment F{j} on __Type {{"));
        for k in 0..4 {
            query.push_str(&format!(" k{k}: ofType {{ ...F{next} }}"));
            query.push_str(&format!(" k{k}: ofType {{"));
            for k2 in 0..4 {
                query.push_str(&format!(" k{k2}: ofType {{ ...F{skip} }}"));
            }
            query.push_str(" }");
        }
        query.push_str(" }");
    }
    let last_branch = depth - 1;
    query.push_str(&format!(" fragment F{last_branch} on __Type {{"));
    for k in 0..4 {
        query.push_str(&format!(" k{k}: ofType {{ ...F{depth} }}"));
    }
    if conflict_leaf {
        query.push_str(" k0: ofType { leaf: kind } }");
        query.push_str(&format!(" fragment F{depth} on __Type {{ leaf: name }}"));
    } else {
        query.push_str(" }");
        query.push_str(&format!(" fragment F{depth} on __Type {{ name }}"));
    }
    query
}

#[test]
fn multi_subset_bucket_fragment_dag_validates_in_polynomial_time() {
    let schema = user_schema();

    let valid = build_multi_subset_bucket_fragment_dag(14, false);
    let data = execute_via_production_path(&schema, &valid)
        .expect("depth-14 4-key multi-subset bucket fragment DAG must validate in polynomial time");
    assert_eq!(
        data["__type"],
        json!({ "k0": null, "k1": null, "k2": null, "k3": null })
    );

    let conflicting = build_multi_subset_bucket_fragment_dag(14, true);
    let err = execute_via_production_path(&schema, &conflicting)
        .expect_err("depth-14 multi-subset bucket DAG with conflicting leaf must fail");
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );
}

#[test]
fn non_leaf_sibling_groups_collect_leaf_fragments_once_per_group() {
    let schema = user_schema();
    let n = 24;
    let k = 64;
    let mut query = String::from("{");
    for i in 0..n {
        query.push_str(&format!(
            " t: __type(name: \"User\") {{ o{i}: ofType {{ name }} ...A ...B }}"
        ));
    }
    query.push_str(" } fragment A on __Type {");
    for i in 0..k {
        query.push_str(&format!(" a{i}: name"));
    }
    query.push_str(" } fragment B on __Type {");
    for i in 0..k {
        query.push_str(&format!(" b{i}: name"));
    }
    query.push_str(" }");

    reset_leaf_collect_calls();
    let data = execute_via_production_path(&schema, &query)
        .expect("repeated non-leaf sibling groups over leaf-only fragments must validate");
    assert_eq!(data["t"]["a0"], "User");
    assert_eq!(data["t"]["b63"], "User");
    assert_eq!(data["t"]["o23"], JsonValue::Null);
    assert_eq!(
        leaf_collect_calls(),
        2,
        "each leaf-only fragment must be collected once, not once per sibling pair"
    );

    let conflicting = query
        .replace("b63: name", "b63: name shared: name")
        .replace(
            " fragment A on __Type {",
            " fragment A on __Type { shared: kind",
        );
    let err = execute_via_production_path(&schema, &conflicting)
        .expect_err("conflicting leaf-only fragments under repeated sibling groups must fail");
    assert!(
        err.to_string().contains("conflict"),
        "unexpected error: {err}"
    );
}
