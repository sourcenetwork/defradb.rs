use super::*;
use async_graphql::registry::{MetaType, MetaTypeName};

#[test]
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
        .registry()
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
            let MetaType::InputObject { input_fields, .. } = ty else {
                return None;
            };
            names.extend(input_fields.keys().cloned());
            Some((name, input_fields))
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
                fields.get(field).map(|field| field.ty.clone()),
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
    let registry = schema.registry();
    let mut compared = 0;
    for (parent, ty) in &registry.types {
        if parent.starts_with("__") {
            continue;
        }
        let MetaType::Object { fields, .. } = ty else {
            continue;
        };
        for (name, field) in fields {
            if name.starts_with("__") {
                continue;
            }
            let output = MetaTypeName::concrete_typename(&field.ty);
            if !matches!(registry.types.get(output), Some(MetaType::Object { .. })) {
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
        let Some(MetaType::Object { fields, .. }) = registry.types.get(parent) else {
            panic!("expected {parent} in the native registry");
        };
        for (name, field) in fields {
            if !name.starts_with("__")
                && matches!(
                    registry
                        .types
                        .get(MetaTypeName::concrete_typename(&field.ty)),
                    Some(MetaType::Scalar { .. } | MetaType::Enum { .. })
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
