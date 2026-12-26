use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashSet};
use schema::{CollectionVersion, FieldKind};

use crate::schema_targets::similarity_targets;

pub(crate) fn input_names(collections: &[Arc<CollectionVersion>]) -> RapidHashSet<String> {
    let mut names = RapidHashSet::new();
    for name in [
        "Ordering",
        "ExplainType",
        "CommitStatus",
        "CommitsFilterArg",
        "CommitsFieldNameFilterArg",
        "CommitsHeightFilterArg",
        "commitsOrderArg",
        "commitFields",
        "commitCountFieldArg",
        "commitNumericFieldArg",
    ] {
        names.insert(name.into());
    }
    for scalar in [
        "ID", "String", "Int", "Float", "Float32", "Float64", "Boolean", "DateTime",
    ] {
        names.insert(format!("{scalar}OperatorBlock"));
    }
    for scalar in ["Int", "Float32", "Float64", "Boolean", "String"] {
        for prefix in ["", "NotNull"] {
            names.insert(format!("{prefix}{scalar}FilterArg"));
            names.insert(format!("{prefix}{scalar}ListOperatorBlock"));
        }
    }
    for collection in collections {
        for suffix in [
            "FilterArg",
            "OrderArg",
            "Field",
            "MutationInputArg",
            "NumericFieldsArg",
            "__CountSelector",
            "___version__CountSelector",
            "__NumericSelector",
        ] {
            names.insert(format!("{}{suffix}", collection.name));
        }
        if !collection.is_embedded_only {
            names.insert(format!("{}ExplicitField", collection.name));
        }
        for field in &collection.fields {
            if let FieldKind::ScalarArray(array) = &field.kind {
                names.insert(format!(
                    "{}__{}__CountSelector",
                    collection.name, field.name
                ));
                if array.element_kind().is_numeric() {
                    names.insert(format!(
                        "{}__{}__NumericSelector",
                        collection.name, field.name
                    ));
                }
            }
        }
        for field in similarity_targets(collection, collections) {
            if let FieldKind::ScalarArray(array) = &field.kind {
                if array.element_kind().is_numeric() {
                    names.insert("VectorDistanceMetric".into());
                    names.insert(format!(
                        "{}__{}__SimilaritySelector",
                        collection.name, field.name
                    ));
                }
            }
        }
    }
    names
}

#[cfg(all(test, feature = "introspection"))]
mod tests {
    use super::*;
    use crate::runner::introspection::schema_model::TypeDef;

    #[test]
    #[mantra_macros::req_test("defra.wasm.schema_introspection")]
    fn browser_input_names_match_native_registration() {
        let collection = Arc::new(CollectionVersion::new(
            "User",
            "user",
            "user",
            vec![schema::FieldDescription::new(
                "1",
                "scores",
                FieldKind::int_array(),
                schema::CType::LwwRegister,
            )],
        ));
        for collections in [&[][..], std::slice::from_ref(&collection)] {
            let schema =
                crate::runner::introspection::build_introspection_schema(collections).unwrap();
            let native: RapidHashSet<_> = schema
                .types
                .iter()
                .filter(|(name, ty)| {
                    matches!(ty, TypeDef::InputObject(_) | TypeDef::Enum(_))
                        && !name.starts_with("__")
                })
                .map(|(name, _)| name.clone())
                .collect();
            assert_eq!(input_names(collections), native);
            let positions = super::super::variable_positions_disabled::Positions::new(collections);
            for name in &native {
                assert!(positions.has_input_type(name), "{name}");
            }
            assert!(!positions.has_input_type("UnregisteredFilterArg"));
        }
    }
}
