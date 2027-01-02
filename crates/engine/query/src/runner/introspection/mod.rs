//! GraphQL introspection support.
//!
//! This module provides native GraphQL introspection query execution.
//! Introspection queries (__schema, __type, __typename) are executed against a
//! dynamically generated schema based on the current collections.

mod aggregates;
mod builtins;
pub(crate) mod cache;
mod collection;
mod commits;
mod descriptions;
mod eval;
mod executor;
mod input_types;
mod mutations;
mod operators;
pub(crate) mod schema_builder;
pub(crate) mod schema_model;

use rapidhash::{RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, FieldDescription, FieldKind};
use serde_json::Value as JsonValue;
use std::sync::Arc;

use crate::error::Result;

use descriptions as d;
pub(crate) use schema_builder::IntrospectionSchema;
use schema_model::{
    FieldDef as Field, InputValueDef as InputValue, ObjectDef as Object, ScalarDef as Scalar,
    TypeRef,
};

use aggregates::{build_aggregate_types_for_collection, build_numeric_fields_enum};
use collection::{build_blob_type, build_collection_type, build_commit_type};
use commits::{
    build_commit_count_field_arg, build_commit_fields_enum, build_commit_numeric_field_arg,
    build_commit_status_enum, build_commits_field_name_filter_arg, build_commits_filter_arg,
    build_commits_height_filter_arg, build_commits_order_arg, build_signature_type,
};
use input_types::{
    build_explicit_field_enum, build_field_enum, build_filter_input_type,
    build_mutation_input_type, build_order_input_type,
};
use mutations::{build_explain_enum, build_mutation_type, build_ordering_enum};
use operators::{
    build_blob_identity, build_blob_operator_block, build_bool_filter_arg,
    build_bool_list_operator_block, build_bool_operator_block, build_datetime_operator_block,
    build_float32_filter_arg, build_float32_list_operator_block, build_float32_operator_block,
    build_float64_filter_arg, build_float64_list_operator_block, build_float64_operator_block,
    build_float_operator_block, build_id_operator_block, build_int_filter_arg,
    build_int_list_operator_block, build_int_operator_block, build_not_null_bool_filter_arg,
    build_not_null_bool_list_operator_block, build_not_null_float32_filter_arg,
    build_not_null_float32_list_operator_block, build_not_null_float64_filter_arg,
    build_not_null_float64_list_operator_block, build_not_null_int_filter_arg,
    build_not_null_int_list_operator_block, build_not_null_string_filter_arg,
    build_not_null_string_list_operator_block, build_string_filter_arg,
    build_string_list_operator_block, build_string_operator_block,
};

/// The fields a `SIMILARITY` on `collection` may target: its own, and the
/// embeddings over its `@chunk` fields, which live on its chunk collections.
fn similarity_targets<'a>(
    collection: &'a CollectionVersion,
    collections: &'a [Arc<CollectionVersion>],
) -> Vec<&'a FieldDescription> {
    let mut targets: Vec<&FieldDescription> = collection.fields.iter().collect();
    for chunks in collections.iter().map(Arc::as_ref) {
        for embedding in &chunks.vector_embeddings {
            let name = &embedding.field_name;
            if collection.chunk_embedding(name, [chunks]).is_some() {
                targets.extend(chunks.field_by_name(name));
            }
        }
    }
    targets
}

/// `collection` as the schema shows it: without each relation field whose
/// target is not one of `names`, the types the schema has. One field naming a
/// type the schema lacks would fail it for every collection
/// (`defra.view.sync.view_only.embedded_types.unlisted`).
fn listed_fields(
    collection: &Arc<CollectionVersion>,
    id_to_name: &RapidHashMap<String, String>,
    names: &RapidHashSet<&str>,
) -> Arc<CollectionVersion> {
    let is_listed = |field: &FieldDescription| match &field.kind {
        FieldKind::Named { name, .. } => names.contains(name.as_str()),
        kind => collection::relation_target(kind, id_to_name, &collection.name)
            .is_none_or(|(target, _)| names.contains(target.as_str())),
    };
    if collection.fields.iter().all(is_listed) {
        return Arc::clone(collection);
    }
    let mut listed = CollectionVersion::clone(collection);
    listed.fields.retain(|field| {
        let keep = is_listed(field);
        if !keep {
            tracing::warn!(
                collection_name = %collection.name,
                field_name = %field.name,
                "Field left out of the GraphQL schema: this node does not list its type"
            );
        }
        keep
    });
    Arc::new(listed)
}

/// Build an introspection schema from collections.
pub fn build_introspection_schema(
    collections: &[Arc<CollectionVersion>],
) -> Result<Arc<IntrospectionSchema>> {
    // Build a mapping from collection ID to collection name for relation resolution
    let mut id_to_name: RapidHashMap<String, String> = collections
        .iter()
        .map(|c| (c.collection_id.clone(), c.name.clone()))
        .collect();

    // Add version_id → name entries so that CID-based relation references
    // (common in views with embedded schemas) can resolve to collection names.
    for c in collections {
        if !c.version_id.is_empty() {
            id_to_name
                .entry(c.version_id.clone())
                .or_insert_with(|| c.name.clone());
        }
    }

    // Add relative_id → name entries for collections in collection sets.
    // This allows SelfRef fields (which use relative_id as their identifier)
    // to resolve to the correct collection name during introspection.
    for c in collections {
        if let Some(ref set) = c.collection_set {
            id_to_name.insert(set.relative_id.to_string(), c.name.clone());
        }
    }

    // Start with basic scalar types
    // Register Mutation root when collections exist so MutationInputArg types are reachable
    let mutation_name = if collections.is_empty() {
        None
    } else {
        Some("Mutation")
    };
    let mut schema_builder =
        IntrospectionSchema::build("Query", mutation_name, Some("Subscription"));

    // Build a Query type with fields for each collection
    let mut query_type = Object::new("Query");
    // Subscriptions are served over SSE; this type only describes them.
    let mut subscription_type = Object::new("Subscription");

    let names: RapidHashSet<&str> = collections.iter().map(|c| c.name.as_str()).collect();

    // Create object types for each collection and add query fields
    for collection in collections {
        let listed = listed_fields(collection, &id_to_name, &names);
        // Create object type for this collection (always register for type system)
        let targets = similarity_targets(collection, collections);
        let obj_type = build_collection_type(&listed, &id_to_name, &targets);
        schema_builder = schema_builder.register(obj_type);

        // Create filter input type
        let filter_type = build_filter_input_type(&listed, &id_to_name);
        schema_builder = schema_builder.register(filter_type);

        // Create order input type
        let order_type = build_order_input_type(&listed, &id_to_name);
        schema_builder = schema_builder.register(order_type);

        // Create Field enum for this collection (e.g., UserField)
        let field_enum = build_field_enum(collection);
        schema_builder = schema_builder.register(field_enum);
        if !collection.is_embedded_only {
            schema_builder = schema_builder.register(build_explicit_field_enum(collection));
        }

        // Add mutation input types (needed even for embedded types since
        // non-embedded types may reference them in their mutation inputs)
        let mutation_input = build_mutation_input_type(collection);
        schema_builder = schema_builder.register(mutation_input);

        // Add aggregate selector types
        let agg_types = build_aggregate_types_for_collection(collection, &targets);
        for agg_type in agg_types {
            schema_builder = schema_builder.register(agg_type);
        }

        // Add numeric fields enum
        let numeric_enum = build_numeric_fields_enum(collection);
        schema_builder = schema_builder.register(numeric_enum);

        // Embedded-only types (interface types from view SDL) are registered in the type
        // system but not as root query fields - they can only be accessed via relations.
        if collection.is_embedded_only {
            continue;
        }

        // Add query field for this collection (e.g., User)
        // Args sorted alphabetically to match Go introspection output
        query_type = query_type.field(select_args(&collection.name).into_iter().fold(
            Field::new(
                &collection.name,
                TypeRef::named_nn_list_nn(&collection.name),
            ),
            Field::argument,
        ));
        subscription_type = subscription_type.field(subscription_field(
            &collection.name,
            TypeRef::named_list(&collection.name),
            select_args(&collection.name),
        ));
    }

    let arrival = Object::new("DocumentArrival")
        .field(Field::new("cursor", TypeRef::named_nn("String")))
        .field(Field::new("docID", TypeRef::named_nn("ID")));
    let arrival_page = Object::new("DocumentArrivalPage")
        .field(Field::new("head", TypeRef::named_nn("String")))
        .field(Field::new("next", TypeRef::named_nn("String")))
        .field(Field::new(
            "entries",
            TypeRef::named_nn_list_nn("DocumentArrival"),
        ));
    schema_builder = schema_builder.register(arrival).register(arrival_page);
    query_type = query_type.field(
        Field::new("_documentArrivals", TypeRef::named_nn("DocumentArrivalPage"))
            .description("Reads committed document arrivals in local commit order. Creates made by the current transaction appear only after that transaction commits.")
            .argument(InputValue::new("collection", TypeRef::named_nn("String")))
            .argument(InputValue::new("after", TypeRef::named("String")))
            .argument(InputValue::new("limit", TypeRef::named("Int")))
            .argument(InputValue::new("docID", TypeRef::named_nn_list("ID"))),
    );

    let update = Object::new("DocumentUpdate")
        .field(Field::new("cursor", TypeRef::named_nn("String")))
        .field(Field::new("docID", TypeRef::named_nn("ID")))
        .field(Field::new("cid", TypeRef::named_nn("String")));
    let update_page = Object::new("DocumentUpdatePage")
        .field(Field::new("head", TypeRef::named_nn("String")))
        .field(Field::new("next", TypeRef::named_nn("String")))
        .field(Field::new(
            "entries",
            TypeRef::named_nn_list_nn("DocumentUpdate"),
        ));
    schema_builder = schema_builder.register(update).register(update_page);
    query_type = query_type.field(
        Field::new("_documentUpdates", TypeRef::named_nn("DocumentUpdatePage"))
            .argument(InputValue::new("collection", TypeRef::named_nn("String")))
            .argument(InputValue::new("after", TypeRef::named("String")))
            .argument(InputValue::new("limit", TypeRef::named("Int"))),
    );

    let json_conflict = Object::new("JsonConflict")
        .field(Field::new("path", TypeRef::named_nn_list_nn("String")))
        .field(Field::new("cid", TypeRef::named("String")))
        .field(Field::new("height", TypeRef::named_nn("Int")))
        .field(Field::new("value", TypeRef::named("JSON")))
        .field(Field::new("deleted", TypeRef::named_nn("Boolean")));
    schema_builder = schema_builder.register(json_conflict);
    query_type = query_type.field(
        Field::new("_jsonConflicts", TypeRef::named_nn_list_nn("JsonConflict"))
            .description("Lists, for each path of a document's Json field, the concurrent edits its winner beat.")
            .argument(InputValue::new("collection", TypeRef::named_nn("String")))
            .argument(InputValue::new("docID", TypeRef::named_nn("ID")))
            .argument(InputValue::new("field", TypeRef::named_nn("String"))),
    );

    // Register Commit type and supporting types
    schema_builder = schema_builder
        .register(build_commit_type())
        .register(build_signature_type())
        .register(build_commits_filter_arg())
        .register(build_commits_field_name_filter_arg())
        .register(build_commits_height_filter_arg())
        .register(build_commits_order_arg())
        .register(build_commit_fields_enum())
        .register(build_commit_count_field_arg())
        .register(build_commit_numeric_field_arg())
        .register(build_commit_status_enum());

    // Add _commits query field (unconditionally, like Go)
    query_type = query_type.field(commits_args().into_iter().fold(
        Field::new("_commits", TypeRef::named_list("Commit")).description(d::COMMITS_QUERY),
        Field::argument,
    ));
    subscription_type = subscription_type.field(
        subscription_field("_commits", TypeRef::named_list("Commit"), commits_args())
            .description(d::COMMITS_QUERY),
    );
    schema_builder = schema_builder.register(subscription_type);

    // Register standard scalars and filter types
    schema_builder = schema_builder
        .register(Scalar::new("DateTime").description(d::DATETIME_SCALAR))
        .register(build_blob_type())
        .register(Scalar::new("JSON").description(d::JSON_SCALAR))
        .register(Scalar::new("Float32").description(d::FLOAT32_SCALAR))
        .register(Scalar::new("Float64").description(d::FLOAT64_SCALAR))
        .register(build_explain_enum())
        .register(build_ordering_enum())
        .register(build_id_operator_block())
        .register(build_string_operator_block())
        .register(build_int_operator_block())
        .register(build_float_operator_block())
        .register(build_float32_operator_block())
        .register(build_float64_operator_block())
        .register(build_bool_operator_block())
        .register(build_datetime_operator_block())
        .register(build_blob_identity())
        .register(build_blob_operator_block())
        // List operator blocks for inline array filters
        .register(build_not_null_int_filter_arg())
        .register(build_not_null_float64_filter_arg())
        .register(build_not_null_float32_filter_arg())
        .register(build_not_null_bool_filter_arg())
        .register(build_not_null_string_filter_arg())
        .register(build_int_filter_arg())
        .register(build_float64_filter_arg())
        .register(build_float32_filter_arg())
        .register(build_bool_filter_arg())
        .register(build_string_filter_arg())
        // List operator blocks
        .register(build_int_list_operator_block())
        .register(build_not_null_int_list_operator_block())
        .register(build_float64_list_operator_block())
        .register(build_not_null_float64_list_operator_block())
        .register(build_float32_list_operator_block())
        .register(build_not_null_float32_list_operator_block())
        .register(build_bool_list_operator_block())
        .register(build_not_null_bool_list_operator_block())
        .register(build_string_list_operator_block())
        .register(build_not_null_string_list_operator_block());

    // Add top-level aggregate fields to Query
    if !collections.is_empty() {
        // _count: takes one arg per non-embedded collection
        let mut count_field = Field::new("COUNT", TypeRef::named_nn("Int")).description(d::COUNT);
        for collection in collections {
            if collection.is_embedded_only {
                continue;
            }
            count_field = count_field.argument(InputValue::new(
                &collection.name,
                TypeRef::named(format!("{}__CountSelector", collection.name)),
            ));
        }
        query_type = query_type.field(count_field);

        // _sum, _avg: takes one arg per non-embedded collection
        for (agg_name, description) in &[
            ("SUM", d::SUM),
            ("AVG", d::AVG),
            ("MIN", d::MIN),
            ("MAX", d::MAX),
        ] {
            let output = match *agg_name {
                "SUM" | "AVG" => TypeRef::named_nn("Float"),
                _ => TypeRef::named("Float"),
            };
            let mut agg_field = Field::new(*agg_name, output).description(*description);
            for collection in collections {
                if collection.is_embedded_only {
                    continue;
                }
                agg_field = agg_field.argument(InputValue::new(
                    &collection.name,
                    TypeRef::named(format!("{}__NumericSelector", collection.name)),
                ));
            }
            query_type = query_type.field(agg_field);
        }
    }

    // If no collections, add a placeholder field to Query (required by GraphQL spec)
    if collections.is_empty() {
        query_type = query_type.field(Field::new("_placeholder", TypeRef::named("String")));
    }

    // Add a hidden field referencing ExplainType so it appears in introspection.
    // The builder only includes registered types that are reachable from the type graph.
    // ExplainType is used as a directive argument in Go but we need it in __schema.types.
    query_type = query_type.field(
        Field::new("_explainType", TypeRef::named("ExplainType"))
            .argument(InputValue::new("type", TypeRef::named("ExplainType"))),
    );

    schema_builder = schema_builder.register(query_type);

    // Add mutation type if we have collections
    if !collections.is_empty() {
        let mutation_type = build_mutation_type(collections);
        schema_builder = schema_builder.register(mutation_type);
    }

    schema_builder.finish()
}

/// Execute an introspection query, building the schema for it first.
#[cfg(test)]
pub(crate) async fn execute_introspection(
    collections: &[Arc<CollectionVersion>],
    query: &str,
) -> Result<JsonValue> {
    let schema = build_introspection_schema(collections)?;
    execute_against(&schema, query)
}

/// Execute an introspection query against an already-built schema.
pub(crate) fn execute_against(schema: &IntrospectionSchema, query: &str) -> Result<JsonValue> {
    executor::execute_introspection_query(schema, query)
}

/// The arguments of a collection select, on the query and subscription roots.
fn select_args(collection: &str) -> Vec<InputValue> {
    vec![
        InputValue::new("cid", TypeRef::named_nn_list("ID")).description(d::CID_ARG),
        InputValue::new("docID", TypeRef::named_nn_list("ID")).description(d::DOC_IDS_ARG),
        InputValue::new("filter", TypeRef::named(format!("{collection}FilterArg")))
            .description(d::SELECT_FILTER_ARG),
        InputValue::new(
            "groupBy",
            TypeRef::named_nn_list(format!("{collection}Field")),
        )
        .description(d::GROUP_BY_ARG),
        InputValue::new("limit", TypeRef::named("Int")).description(d::LIMIT_ARG),
        InputValue::new("offset", TypeRef::named("Int")).description(d::OFFSET_ARG),
        InputValue::new(
            "order",
            TypeRef::named_list(format!("{collection}OrderArg")),
        )
        .description(d::ORDER_ARG),
        InputValue::new("showDeleted", TypeRef::named("Boolean")).description(d::SHOW_DELETED_ARG),
    ]
}

/// The arguments of `_commits`, on the query and subscription roots.
fn commits_args() -> Vec<InputValue> {
    vec![
        InputValue::new("cid", TypeRef::named_nn_list("ID")).description(d::COMMIT_CID_ARG),
        InputValue::new("depth", TypeRef::named("Int")).description(d::COMMITS_DEPTH_ARG),
        InputValue::new("docID", TypeRef::named_nn_list("ID")).description(d::COMMIT_DOC_ID_ARG),
        InputValue::new("filter", TypeRef::named("CommitsFilterArg"))
            .description(d::COMMIT_FILTER_ARG),
        InputValue::new("groupBy", TypeRef::named_nn_list("commitFields"))
            .description(d::GROUP_BY_ARG),
        InputValue::new("limit", TypeRef::named("Int")).description(d::LIMIT_ARG),
        InputValue::new("offset", TypeRef::named("Int")).description(d::OFFSET_ARG),
        InputValue::new("order", TypeRef::named_list("commitsOrderArg")).description(d::ORDER_ARG),
    ]
}

/// A subscription root field: introspection only reads its signature.
fn subscription_field(name: &str, ty: TypeRef, args: Vec<InputValue>) -> Field {
    args.into_iter().fold(Field::new(name, ty), Field::argument)
}

#[cfg(test)]
#[path = "executor_tests.rs"]
mod executor_tests;

#[cfg(test)]
#[path = "named_relation_tests.rs"]
mod named_relation_tests;
#[cfg(test)]
#[path = "unlisted_type_tests.rs"]
mod unlisted_type_tests;

#[cfg(test)]
mod tests {
    use regolith::sync::Barrier;

    use super::*;
    use schema::{FieldDescription, FieldKind, ScalarArrayKind};

    fn assert_non_null_aggregate(object: &JsonValue, field_name: &str, scalar_name: &str) {
        let field = object["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["name"] == field_name)
            .unwrap();
        assert_eq!(field["type"]["kind"], "NON_NULL");
        assert_eq!(field["type"]["ofType"]["kind"], "SCALAR");
        assert_eq!(field["type"]["ofType"]["name"], scalar_name);
    }

    /// A bare `{ __typename }` (e.g. a GraphQL health probe) must resolve to
    /// the root query type name via the introspection engine, not fail as an
    /// unknown collection. Regression test for #1124.
    #[test]
    fn root_typename_returns_query() {
        workers::block_on(async {
            let result = execute_introspection(&[], "{ __typename }")
                .await
                .expect("introspection execution should succeed");
            assert_eq!(result, serde_json::json!({ "__typename": "Query" }));
        })
        .unwrap()
    }

    #[test]
    fn aggregate_nullability_matches_go() {
        workers::block_on(async {
            let collection = CollectionVersion::new("Users", "v1", "users", vec![]);
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"query {
                collection: __type(name: "Users") {
                    fields { name type { kind name ofType { kind name } } }
                }
                query: __type(name: "Query") {
                    fields { name type { kind name ofType { kind name } } }
                }
                commit: __type(name: "Commit") {
                    fields { name type { kind name ofType { kind name } } }
                }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            for type_name in ["collection", "query", "commit"] {
                assert_non_null_aggregate(&result[type_name], "AVG", "Float");
                if type_name != "commit" {
                    assert_non_null_aggregate(&result[type_name], "COUNT", "Int");
                }
                assert_non_null_aggregate(&result[type_name], "SUM", "Float");
            }
            // Go's `Commit.COUNT` is a nullable `Int`.
            let commit_count = result["commit"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == "COUNT")
                .unwrap();
            assert_eq!(commit_count["type"]["kind"], "SCALAR");
            assert_eq!(commit_count["type"]["name"], "Int");
        })
        .unwrap()
    }

    #[test]
    fn operator_list_and_root_types_match_go() {
        workers::block_on(async {
            // A _docID and a Boolean field put the ID and Boolean operator blocks in the schema.
            let collection = CollectionVersion::new(
                "Users",
                "v1",
                "users",
                vec![
                    FieldDescription::new(
                        "1",
                        "_docID",
                        FieldKind::doc_id(),
                        schema::CType::LwwRegister,
                    ),
                    FieldDescription::new(
                        "2",
                        "verified",
                        FieldKind::bool(),
                        schema::CType::LwwRegister,
                    ),
                ],
            );
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"query {
                id: __type(name: "IDOperatorBlock") {
                    inputFields { name type { kind ofType { kind name } } }
                }
                boolean: __type(name: "BooleanOperatorBlock") {
                    inputFields { name type { kind ofType { kind name } } }
                }
                commits: __type(name: "CommitsFilterArg") {
                    inputFields { name type { kind ofType { kind name } } }
                }
                query: __type(name: "Query") { description }
                mutation: __type(name: "Mutation") { description }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            let element_kind = |type_name: &str, field_name: &str| {
                let field = result[type_name]["inputFields"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{type_name} is not in the schema: {result}"))
                    .iter()
                    .find(|field| field["name"] == field_name)
                    .unwrap_or_else(|| {
                        panic!("{type_name} has no {field_name}: {}", result[type_name])
                    })
                    .clone();
                assert_eq!(field["type"]["kind"], "LIST", "{type_name}.{field_name}");
                field["type"]["ofType"]["kind"].clone()
            };
            for field_name in ["_in", "_nin"] {
                assert_eq!(element_kind("id", field_name), "NON_NULL");
                assert_eq!(element_kind("boolean", field_name), "SCALAR");
            }
            for field_name in ["_and", "_or"] {
                assert_eq!(element_kind("commits", field_name), "NON_NULL");
            }
            assert_eq!(result["query"]["description"], JsonValue::Null);
            assert_eq!(result["mutation"]["description"], JsonValue::Null);
        })
        .unwrap()
    }

    #[test]
    fn collection_count_and_array_types_match_go() {
        workers::block_on(async {
            let collection = CollectionVersion::new(
                "Users",
                "v1",
                "users",
                vec![FieldDescription::new(
                    "1",
                    "tags",
                    FieldKind::ScalarArray(ScalarArrayKind::StringArray),
                    schema::CType::LwwRegister,
                )],
            );
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"query {
                selector: __type(name: "Users__CountSelector") {
                    inputFields {
                        name
                        type { kind name ofType { kind name ofType { kind name } } }
                    }
                }
                collection: __type(name: "Users") {
                    fields {
                        name
                        type { kind name ofType { kind name ofType { kind name } } }
                    }
                }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            let group_by = result["selector"]["inputFields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == "groupBy")
                .unwrap();
            assert_eq!(group_by["type"]["kind"], "LIST");
            assert_eq!(group_by["type"]["ofType"]["kind"], "NON_NULL");
            assert_eq!(group_by["type"]["ofType"]["ofType"]["name"], "UsersField");

            let tags = result["collection"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == "tags")
                .unwrap();
            assert_eq!(tags["type"]["kind"], "LIST");
            assert_eq!(tags["type"]["ofType"]["kind"], "NON_NULL");
            assert_eq!(tags["type"]["ofType"]["ofType"]["name"], "String");
        })
        .unwrap()
    }

    #[test]
    fn mutation_input_fields_are_nullable() {
        workers::block_on(async {
            let collection = CollectionVersion::new(
                "Users",
                "v1",
                "users",
                vec![
                    FieldDescription::new(
                        "1",
                        "name",
                        FieldKind::Scalar(schema::ScalarKind::String),
                        schema::CType::LwwRegister,
                    ),
                    FieldDescription::new(
                        "2",
                        "tags",
                        FieldKind::ScalarArray(ScalarArrayKind::StringArray),
                        schema::CType::LwwRegister,
                    ),
                ],
            );
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"{
                __type(name: "UsersMutationInputArg") {
                    inputFields {
                        name
                        type { kind name ofType { kind name } }
                    }
                }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            let fields = result["__type"]["inputFields"].as_array().unwrap();
            let name = fields.iter().find(|field| field["name"] == "name").unwrap();
            assert_eq!(name["type"]["kind"], "SCALAR");
            assert_eq!(name["type"]["name"], "String");

            let tags = fields.iter().find(|field| field["name"] == "tags").unwrap();
            assert_eq!(tags["type"]["kind"], "LIST");
            assert_eq!(tags["type"]["ofType"]["kind"], "SCALAR");
            assert_eq!(tags["type"]["ofType"]["name"], "String");
        })
        .unwrap()
    }

    /// Go's `truncate_<Collection>` takes `docID: [ID!]` and `filter`, so
    /// introspection lists both, with Go's description for `docID`.
    #[test]
    fn truncate_lists_go_doc_id_argument() {
        workers::block_on(async {
            let collection = CollectionVersion::new("Users", "v1", "users", vec![]);
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"{
                __type(name: "Mutation") {
                    fields {
                        name
                        args {
                            name
                            description
                            type { kind name ofType { kind name ofType { kind name } } }
                        }
                    }
                }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            let truncate = result["__type"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == "truncate_Users")
                .expect("truncate_Users is a mutation");
            let args = truncate["args"].as_array().unwrap();
            let names: Vec<_> = args.iter().map(|arg| arg["name"].clone()).collect();
            assert_eq!(names, ["docID", "filter"]);

            let doc_id = &args[0];
            assert_eq!(doc_id["description"], d::TRUNCATE_IDS_ARG);
            assert_eq!(doc_id["type"]["kind"], "LIST");
            assert_eq!(doc_id["type"]["ofType"]["kind"], "NON_NULL");
            assert_eq!(doc_id["type"]["ofType"]["ofType"]["name"], "ID");
        })
        .unwrap()
    }

    #[test]
    fn mutation_input_is_safe_for_concurrent_first_use() {
        workers::block_on(async {
            const CALLERS: usize = 16;
            const QUERY: &str = r#"{
            __type(name: "UsersMutationInputArg") {
                inputFields {
                    name
                    type { kind name ofType { kind name } }
                }
            }
        }"#;

            let collection = CollectionVersion::new(
                "Users",
                "v1",
                "users",
                vec![
                    FieldDescription::new(
                        "1",
                        "name",
                        FieldKind::Scalar(schema::ScalarKind::NillableString),
                        schema::CType::LwwRegister,
                    ),
                    FieldDescription::new(
                        "2",
                        "tags",
                        FieldKind::ScalarArray(ScalarArrayKind::StringArray),
                        schema::CType::LwwRegister,
                    ),
                ],
            );
            let schema = build_introspection_schema(&[Arc::new(collection)]).unwrap();
            let barrier = Arc::new(Barrier::new(CALLERS));

            let handles: Vec<_> = (0..CALLERS)
                .map(|_| {
                    let (schema, barrier) = (schema.clone(), barrier.clone());
                    workers::spawn(None, "test", move || async move {
                        barrier.wait().await;
                        execute_against(&schema, QUERY).unwrap()
                    })
                    .unwrap()
                })
                .collect();
            let mut results = Vec::<JsonValue>::with_capacity(CALLERS);
            for handle in handles {
                results.push(handle.await.unwrap());
            }

            for result in &results[1..] {
                assert_eq!(result, &results[0]);
            }
            let fields = results[0]["__type"]["inputFields"].as_array().unwrap();
            assert_eq!(fields.len(), 2);
            assert!(fields.iter().any(|field| field["name"] == "name"));
            assert!(fields.iter().any(|field| field["name"] == "tags"));
        })
        .unwrap()
    }

    #[test]
    fn the_blob_member_type_is_the_object_a_blob_field_reads_as() {
        workers::block_on(async {
            let collection = CollectionVersion::new(
                "Recording",
                "v1",
                "recording",
                vec![FieldDescription::new(
                    "1",
                    "audio",
                    FieldKind::blob(),
                    schema::CType::LwwRegister,
                )],
            );
            let result = execute_introspection(
                &[Arc::new(collection)],
                r#"{
                blob: __type(name: "Blob") {
                    kind
                    fields {
                        name
                        type { kind name ofType { kind name } }
                        args { name type { kind name ofType { kind name } } }
                    }
                }
                recording: __type(name: "Recording") {
                    fields { name type { kind name } }
                }
            }"#,
            )
            .await
            .expect("introspection execution should succeed");

            assert_eq!(result["blob"]["kind"], "OBJECT");
            let audio = result["recording"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|field| field["name"] == "audio")
                .expect("audio is a field of Recording");
            assert_eq!(audio["type"]["kind"], "OBJECT");
            assert_eq!(audio["type"]["name"], "Blob");

            let fields = result["blob"]["fields"].as_array().unwrap();
            let has = |name: &str| {
                fields
                    .iter()
                    .find(|field| field["name"] == name)
                    .unwrap_or_else(|| panic!("Blob has no {name}"))
                    .clone()
            };
            for member in ["hash", "size", "local"] {
                assert_eq!(has(member)["type"]["kind"], "NON_NULL", "{member}");
            }
            assert_eq!(has("hash")["type"]["ofType"]["name"], "String");
            assert_eq!(has("size")["type"]["ofType"]["name"], "Int");
            assert_eq!(has("local")["type"]["ofType"]["name"], "Boolean");
            assert_eq!(has("bytes")["type"]["name"], "String");
            let args: Vec<_> = has("bytes")["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg["name"].as_str().unwrap().to_string())
                .collect();
            assert_eq!(args, ["offset", "length"]);
        })
        .unwrap()
    }
}

#[cfg(test)]
mod reserved_name_tests {
    use super::*;

    /// Every type the schema registers on its own, beside those a collection
    /// brings (named after it), is a name a collection may not take; else a
    /// collection of that name would replace the built-in type.
    #[test]
    fn every_built_in_type_name_is_reserved() {
        let users = CollectionVersion::new(
            "Users",
            "v1",
            "users",
            vec![
                schema::FieldDescription::new(
                    "1",
                    "name",
                    schema::FieldKind::string(),
                    schema::CType::LwwRegister,
                ),
                // a numeric array brings the similarity selector and its metric enum
                schema::FieldDescription::new(
                    "2",
                    "embedding",
                    schema::FieldKind::ScalarArray(schema::ScalarArrayKind::Float32Array),
                    schema::CType::LwwRegister,
                ),
            ],
        );
        for collections in [Vec::new(), vec![Arc::new(users)]] {
            let schema = build_introspection_schema(&collections).unwrap();
            let unreserved: Vec<&str> = schema
                .types
                .keys()
                .map(String::as_str)
                .filter(|name| !name.starts_with("Users"))
                .filter(|name| !schema::definition_validation::is_reserved_collection_name(name))
                .collect();
            assert!(
                unreserved.is_empty(),
                "built-in types not reserved: {unreserved:?}"
            );
        }
    }
}
