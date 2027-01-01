use super::*;
use crate::runner::introspection::schema_model::TypeDef;

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn browser_operator_positions_match_every_native_operator_field() {
    let collections = [
        Arc::new(CollectionVersion::new("User", "user", "user", vec![])),
        Arc::new(CollectionVersion::new(
            "NotNullInt",
            "not-null-int",
            "not-null-int",
            vec![],
        )),
    ];
    let schema = crate::runner::introspection::build_introspection_schema(&collections).unwrap();
    let positions = Positions::new(&collections);
    let mut names = rapidhash::RapidHashSet::new();
    let inputs: Vec<_> = schema
        .types
        .iter()
        .filter_map(|(name, ty)| {
            let scalar = name
                .strip_suffix("FilterArg")
                .map(|name| name.strip_prefix("NotNull").unwrap_or(name));
            if name != "CommitsFieldNameFilterArg"
                && !name.ends_with("OperatorBlock")
                && !scalar.is_some_and(|name| {
                    matches!(
                        name,
                        "ID" | "Boolean"
                            | "Int"
                            | "Float"
                            | "Float32"
                            | "Float64"
                            | "DateTime"
                            | "String"
                    )
                })
            {
                return None;
            }
            let TypeDef::InputObject(input) = ty else {
                return None;
            };
            names.extend(input.input_fields.iter().map(|field| field.name.clone()));
            Some((name, input))
        })
        .collect();
    assert!(
        inputs.len() >= 20,
        "all native operator families are inspected"
    );
    for (input, fields) in inputs {
        for field in &names {
            assert_eq!(
                positions.input_field(input, field),
                fields
                    .input_field(field)
                    .map(|field| field.ty.to_graphql_string()),
                "{input}.{field}",
            );
        }
    }
    assert_eq!(
        positions.output_shape("Commit", "signature"),
        OutputShape::Object("Signature".into())
    );
    let document =
        graphql_parser::parse_query::<String>("query($n: Int = 1) { User(limit: $n) { _docID } }")
            .unwrap();
    check(&document, &collections).unwrap();
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn browser_object_positions_match_every_native_object_field() {
    let collections = [Arc::new(
        CollectionVersion::new(
            "User",
            "user",
            "user",
            vec![
                schema::FieldDescription::new(
                    "1",
                    "friend",
                    schema::FieldKind::self_ref("1", false),
                    schema::CType::LwwRegister,
                ),
                schema::FieldDescription::new(
                    "2",
                    "friends",
                    schema::FieldKind::self_ref("1", true),
                    schema::CType::LwwRegister,
                ),
            ],
        )
        .with_collection_set(schema::CollectionSetDescription::new("set", 1)),
    )];
    let schema = crate::runner::introspection::build_introspection_schema(&collections).unwrap();
    let positions = Positions::new(&collections);
    let registry = &schema;
    let mut compared = 0;
    for (parent, ty) in &registry.types {
        if parent.starts_with("__") {
            continue;
        }
        let TypeDef::Object(object) = ty else {
            continue;
        };
        for field in &object.fields {
            let name = &field.name;
            if name.starts_with("__") {
                continue;
            }
            let output = field.ty.concrete_typename();
            if !matches!(registry.types.get(output), Some(TypeDef::Object(_))) {
                continue;
            }
            assert_eq!(
                positions.output_shape(parent, name),
                OutputShape::Object(output.into()),
                "{parent}.{name}"
            );
            compared += 1;
        }
    }
    assert!(
        compared >= 12,
        "collection, commit and journal object fields are inspected"
    );
    for parent in [
        "User",
        "Commit",
        "Signature",
        "DocumentArrivalPage",
        "DocumentArrival",
        "DocumentUpdatePage",
        "DocumentUpdate",
        "JsonConflict",
    ] {
        let Some(TypeDef::Object(object)) = registry.types.get(parent) else {
            panic!("expected {parent} in the native registry");
        };
        for field in &object.fields {
            let name = &field.name;
            if !name.starts_with("__")
                && matches!(
                    registry.types.get(field.ty.concrete_typename()),
                    Some(TypeDef::Scalar(_) | TypeDef::Enum(_))
                )
            {
                assert_eq!(
                    positions.output_shape(parent, name),
                    OutputShape::Leaf,
                    "{parent}.{name}"
                );
            }
        }
        assert_eq!(
            positions.output_shape(parent, "noSuchField"),
            OutputShape::Unknown
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.wasm.schema_introspection")]
fn browser_document_output_tables_cover_the_native_registry() {
    let mut view = CollectionVersion::new("UserView", "view", "view", vec![]);
    view.query = Some(schema::QuerySource::new(serde_json::json!({})));
    let mut embedded = CollectionVersion::new("Embedded", "embedded", "embedded", vec![]);
    embedded.is_embedded_only = true;
    let collections = [
        Arc::new(CollectionVersion::new("User", "user", "user", vec![])),
        Arc::new(view),
        Arc::new(embedded),
    ];
    for collections in [&[][..], collections.as_slice()] {
        let schema = crate::runner::introspection::build_introspection_schema(collections).unwrap();
        let registry = &schema;
        let positions = Positions::new(collections);
        for (parent, ty) in &registry.types {
            let TypeDef::Object(object) = ty else {
                continue;
            };
            assert!(positions.has_complete_output(parent), "{parent}");
            for field in &object.fields {
                let name = &field.name;
                if name == "__typename" {
                    continue;
                }
                let output = field.ty.concrete_typename();
                let expected = match registry.types.get(output) {
                    Some(TypeDef::Object(_)) => OutputShape::Object(output.into()),
                    Some(TypeDef::Scalar(_) | TypeDef::Enum(_)) => OutputShape::Leaf,
                    _ => panic!("{parent}.{name} has unclassified native output {output}"),
                };
                assert_eq!(
                    positions.output_shape(parent, name),
                    expected,
                    "{parent}.{name}"
                );
                if parent.starts_with("__") || name == "__type" || name == "__schema" {
                    let position = positions.field(parent, name).expect("known meta field");
                    assert_eq!(
                        position.return_type.as_deref(),
                        match &expected {
                            OutputShape::Object(name) => Some(name.as_str()),
                            _ => None,
                        }
                    );
                    assert_eq!(position.args.len(), field.args.len(), "{parent}.{name}");
                    for argument in field.args.iter().map(|arg| &arg.name) {
                        assert_eq!(
                            position
                                .args
                                .iter()
                                .find(|(name, _)| name == argument)
                                .map(|(_, ty)| ty),
                            Some(&field.arg(argument).unwrap().ty.to_graphql_string()),
                            "{parent}.{name}({argument})"
                        );
                    }
                }
                for argument in field.args.iter().map(|arg| &arg.name) {
                    assert!(
                        positions.has_field_argument(parent, name, argument),
                        "{parent}.{name}({argument})"
                    );
                }
                assert!(!positions.has_field_argument(parent, name, "notARegisteredArgument"));
            }
            assert_eq!(
                positions.output_shape(parent, "notARegisteredField"),
                OutputShape::Unknown
            );
        }
    }
    let positions = Positions::new(&collections);
    for (parent, field) in [
        ("Query", "Embedded"),
        ("Subscription", "Embedded"),
        ("Mutation", "add_Embedded"),
        ("UserView", "_docID"),
    ] {
        assert_eq!(
            positions.output_shape(parent, field),
            OutputShape::Unknown,
            "{parent}.{field}"
        );
    }
}
