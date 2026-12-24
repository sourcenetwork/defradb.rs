use super::IndexNewArgs;
use crate::error::Error;

fn args(field: &str) -> IndexNewArgs {
    IndexNewArgs {
        collection: "User".into(),
        fields: vec![field.into()],
        name: None,
        unique: false,
        vector: None,
    }
}

#[test]
fn parses_default_and_case_insensitive_index_directions() {
    for (field, descending) in [("a", false), ("a:asc", false), ("a:DeSc", true)] {
        let fields = args(field).indexed_fields().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].name, "a");
        assert_eq!(fields[0].descending, descending);
    }
}

#[test]
fn malformed_shape_precedes_invalid_order() {
    for field in ["a:b:c", "a:DESC:c", "a::", "a:b:c:d"] {
        let error = args(field).indexed_fields().unwrap_err();
        let Error::ParsingArgument { name, reason } = error else {
            panic!("unexpected field parsing error: {error}");
        };
        assert_eq!(name, "fields");
        assert_eq!(
            reason,
            format!("invalid or malformed field description. Field: {field}")
        );
    }
    assert!(args("a:b")
        .indexed_fields()
        .unwrap_err()
        .to_string()
        .contains("invalid ascension order"));
}
