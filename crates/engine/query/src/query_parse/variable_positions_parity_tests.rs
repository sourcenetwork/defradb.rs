use super::*;
use async_graphql::registry::MetaType;

#[test]
fn browser_operator_positions_match_every_native_operator_field() {
    let collections = [Arc::new(CollectionVersion::new(
        "User",
        "user",
        "user",
        vec![],
    ))];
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
            if !name.ends_with("OperatorBlock")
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
        positions.output_type("Commit", "signature").as_deref(),
        Some("Signature")
    );
    let document =
        graphql_parser::parse_query::<String>("query($n: Int = 1) { User(limit: $n) { _docID } }")
            .unwrap();
    check(&document, &collections, QueryLimits::default()).unwrap();
}
