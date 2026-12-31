//! What a GraphQL client reads from the schema: every directive, type and
//! description, compared with a committed snapshot.
//!
//! After an intended change, run `just update-introspection-snapshot` and
//! review the diff.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::sdl_parse::{
    known_directive_arguments, parse_sdl, KNOWN_FIELD_DIRECTIVES, KNOWN_TYPE_DIRECTIVES,
};

use super::directives::{defra_directives, directive_types};
use super::schema_model::{DirectiveLocation, TypeDef};
use super::{build_introspection_schema, execute_against, IntrospectionSchema};

/// The introspection query GraphQL clients send, with every option on.
const FULL_QUERY: &str = include_str!("full_introspection.graphql");

/// Scalar, list and vector fields, and one relation.
const COLLECTIONS: &str = r#"
    type Author {
        name: String
        age: Int
        verified: Boolean
        born: DateTime
        height: Float64
        weight: Float32
        picture: Blob
        settings: JSON
        scores: [Int!]
        tags: [String]
        flags: [Boolean!]
        ratings: [Float64!]
        vector: [Float32!]
        books: [Book]
    }
    type Book {
        title: String!
        author: Author
    }
"#;

fn schema(sdl: &str) -> Arc<IntrospectionSchema> {
    let collections: Vec<Arc<CollectionVersion>> =
        parse_sdl(sdl).unwrap().into_iter().map(Arc::new).collect();
    build_introspection_schema(&collections).unwrap()
}

#[mantra_macros::req_test("defra.request.introspection_snapshot")]
#[test]
fn the_introspected_schema_matches_the_snapshot() {
    let introspected = execute_against(&schema(COLLECTIONS), FULL_QUERY).unwrap();
    let mut actual = serde_json::to_string_pretty(&introspected).unwrap();
    actual.push('\n');

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/introspection.json");
    if std::env::var_os("UPDATE_INTROSPECTION_SNAPSHOT").is_some() {
        std::fs::write(&path, &actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap();
    if expected != actual {
        let expected = entries(&serde_json::from_str(&expected).unwrap());
        let actual = entries(&introspected);
        let list = |from: &BTreeSet<String>, to: &BTreeSet<String>| {
            from.difference(to)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n  ")
        };
        panic!(
            "clients would read a different GraphQL schema.\n\
             No longer there:\n  {}\n\
             New:\n  {}\n\
             If this is intended, run `just update-introspection-snapshot` and commit the result.",
            list(&expected, &actual),
            list(&actual, &expected),
        );
    }
}

/// Every named entry of an introspection result with its own properties, as one
/// line each, such as `Author.name: {"description":null,...}`.
fn entries(introspected: &JsonValue) -> BTreeSet<String> {
    fn collect(value: &JsonValue, path: &str, out: &mut BTreeSet<String>) {
        let JsonValue::Object(members) = value else {
            return;
        };
        let mut own = serde_json::Map::new();
        for (key, member) in members {
            match member {
                JsonValue::Array(items) if items.iter().any(|item| item["name"].is_string()) => {
                    for item in items {
                        let name = item["name"].as_str().unwrap_or_default();
                        collect(item, &format!("{path}{key}.{name} "), out);
                    }
                }
                _ => {
                    own.insert(key.clone(), member.clone());
                }
            }
        }
        out.insert(format!("{path}{}", JsonValue::Object(own)));
    }
    let mut out = BTreeSet::new();
    collect(&introspected["__schema"], "", &mut out);
    out
}

/// GraphQL tools reject a schema with an enum, input object or object that has
/// no members.
#[mantra_macros::req_test("defra.request.introspection_snapshot")]
#[test]
fn no_listed_type_is_empty() {
    for sdl in ["", "type Note { title: String }", COLLECTIONS] {
        let introspected = execute_against(&schema(sdl), FULL_QUERY).unwrap();
        for ty in introspected["__schema"]["types"].as_array().unwrap() {
            let members = match ty["kind"].as_str().unwrap() {
                "ENUM" => "enumValues",
                "INPUT_OBJECT" => "inputFields",
                "OBJECT" => "fields",
                _ => continue,
            };
            assert!(
                ty[members].as_array().is_some_and(|list| !list.is_empty()),
                "{} has no {members} for {sdl:?}",
                ty["name"]
            );
        }
    }
}

/// A directive or argument the SDL parser learns must reach clients too, and
/// clients must not be offered one the parser does not know.
#[mantra_macros::req_test("defra.request.introspection_directives")]
#[test]
fn every_sdl_directive_is_listed_with_its_arguments() {
    let listed = defra_directives();
    let named = |location: DirectiveLocation| -> BTreeSet<&str> {
        listed
            .iter()
            .filter(|directive| directive.locations.contains(&location))
            .map(|directive| directive.name.as_str())
            .collect()
    };
    let on_fields: BTreeSet<&str> = KNOWN_FIELD_DIRECTIVES.iter().copied().collect();
    let on_types: BTreeSet<&str> = KNOWN_TYPE_DIRECTIVES.iter().copied().collect();
    assert_eq!(named(DirectiveLocation::FieldDefinition), on_fields);
    assert_eq!(named(DirectiveLocation::Object), on_types);

    for name in on_fields.union(&on_types) {
        let directive = listed.iter().find(|def| def.name == *name).unwrap();
        let args: BTreeSet<&str> = directive.args.iter().map(|arg| arg.name.as_str()).collect();
        let known: BTreeSet<&str> = known_directive_arguments(name).iter().copied().collect();
        assert_eq!(args, known, "@{name}");
    }
}

#[mantra_macros::req_test("defra.request.introspection_directives")]
#[test]
fn every_directive_argument_and_type_is_described() {
    let mut undescribed = Vec::new();
    let mut check = |path: String, description: &Option<String>| {
        if description
            .as_ref()
            .is_none_or(|text| text.trim().is_empty())
        {
            undescribed.push(path);
        }
    };
    for directive in defra_directives() {
        check(format!("@{}", directive.name), &directive.description);
        for arg in &directive.args {
            check(
                format!("@{}.{}", directive.name, arg.name),
                &arg.description,
            );
        }
    }
    for ty in directive_types() {
        let name = ty.name().to_string();
        match ty {
            TypeDef::Scalar(def) => check(name, &def.description),
            TypeDef::Object(def) => check(name, &def.description),
            TypeDef::Enum(def) => {
                check(name.clone(), &def.description);
                for value in &def.values {
                    check(format!("{name}.{}", value.name), &value.description);
                }
            }
            TypeDef::InputObject(def) => {
                check(name.clone(), &def.description);
                for field in &def.input_fields {
                    check(format!("{name}.{}", field.name), &field.description);
                }
            }
        }
    }
    assert!(undescribed.is_empty(), "no description: {undescribed:?}");
}

#[mantra_macros::req_test("defra.request.introspection_name_clash")]
#[test]
fn a_collection_keeps_its_name_when_a_directive_type_has_the_same_one() {
    let names: Vec<String> = directive_types()
        .iter()
        .map(|ty| ty.name().to_string())
        .collect();
    let sdl: String = names
        .iter()
        .map(|name| format!("type {name} {{ title: String }}\n"))
        .collect();
    let schema = schema(&sdl);

    for name in &names {
        let collection = schema.get_type(name).unwrap();
        assert!(
            collection.field_by_name("title").is_some(),
            "{name} is no longer the user's collection"
        );
        assert!(schema.is_visible_type(&format!("{name}Directive")));
    }
    let default = &schema.listed_directives["default"];
    assert_eq!(
        default.arg("value").unwrap().ty.concrete_typename(),
        "AnyDirective"
    );
    let TypeDef::InputObject(vector) = schema.get_type("VectorIndexConfigDirective").unwrap()
    else {
        panic!("the vector configuration is not an input object");
    };
    assert_eq!(
        vector.input_field("hnsw").unwrap().ty.concrete_typename(),
        "HNSWIndexConfigDirective"
    );
}

#[mantra_macros::req_test("defra.request.introspection_name_clash")]
#[test]
fn a_directive_type_skips_a_new_name_that_is_also_taken() {
    let schema = schema("type Any { title: String } type AnyDirective { title: String }");
    let value = schema.listed_directives["default"].arg("value").unwrap();
    assert_eq!(value.ty.concrete_typename(), "AnyDirective_");
}

/// No directive argument may use `Float`: a collection can take that name, and
/// an object is not an input type.
#[mantra_macros::req_test("defra.request.introspection_name_clash")]
#[test]
fn a_collection_named_float_keeps_the_schema_valid() {
    let schema = schema("type Float { title: String }");
    assert!(schema
        .get_type("Float")
        .unwrap()
        .field_by_name("title")
        .is_some());
}

/// Listing a directive must not make an introspection request accept it.
#[mantra_macros::req_test("defra.request.introspection_directives")]
#[test]
fn an_introspection_request_still_takes_only_the_standard_directives() {
    let error = execute_against(
        &schema(COLLECTIONS),
        "query @exhaustive { __schema { queryType { name } } }",
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains(r#"Unknown directive "exhaustive""#),
        "{error}"
    );
}
