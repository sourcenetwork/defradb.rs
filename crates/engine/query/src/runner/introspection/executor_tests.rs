//! Parity and spec-compliance unit tests for the native GraphQL introspection executor.

use std::sync::Arc;

use schema::{CType, CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::{json, Value as JsonValue};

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
