//! What a name of a collection or a field may be: a GraphQL `Name`.

use crate::{CollectionVersion, FieldDescription};

/// Whether `name` is a GraphQL `Name`: `/[_A-Za-z][_0-9A-Za-z]*/`
/// (GraphQL spec 2.1.9). The one place that says so; every name that goes
/// into a query, a definition or a patch is held to it.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// The refusal of a `name` that is not a GraphQL `Name` (see [`is_name`]),
/// in the words Go's schema builder uses.
pub fn name_refusal(name: &str) -> String {
    format!(r#"Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "{name}" does not."#)
}

/// The name a field of a view's stored source query is returned under.
pub fn returned_name(field: &serde_json::Value) -> &str {
    let name = |key| field.get(key).and_then(serde_json::Value::as_str);
    name("Alias").or_else(|| name("Name")).unwrap_or_default()
}

/// The field of `host` a view answers as `name`, where its source query gives `given`.
pub fn answered_field<'a>(
    host: &'a CollectionVersion,
    given: Option<&serde_json::Value>,
    name: &str,
) -> Option<&'a FieldDescription> {
    // A view and a type made for one have the answered names. A collection has its own,
    // and the source may have renamed them.
    let has_answered_names = host.is_embedded_only || host.query.is_some();
    given
        .filter(|_| !has_answered_names)
        .and_then(|given| given.get("Name"))
        .and_then(serde_json::Value::as_str)
        .and_then(|name| host.field_by_name(name))
        .or_else(|| host.field_by_name(name))
}

/// The first name in a view's source query (Go's `request.Select` JSON) that
/// is not a GraphQL `Name`, as its [`name_refusal`]; `None` when every
/// collection, field, alias and argument field the query names is one, at
/// every depth. The query's filter holds values and operators, which no
/// query text is built from, so it is not walked.
///
/// The host and child of an aggregate target, and a field of an order
/// condition, are empty when the query names none (`_sum(field: age)` has no
/// host, `order: ASC` orders by the value itself), so those may be empty.
pub fn query_select_refusal(select: &serde_json::Value) -> Option<String> {
    use serde_json::Value;

    fn refused(name: &str) -> Option<String> {
        (!is_name(name)).then(|| name_refusal(name))
    }

    fn refused_unless_empty(name: &str) -> Option<String> {
        if name.is_empty() {
            None
        } else {
            refused(name)
        }
    }

    fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }

    match select {
        Value::String(name) => refused(name),
        Value::Object(object) => {
            for key in ["Name", "Alias"] {
                if let Some(refusal) = object.get(key).and_then(Value::as_str).and_then(refused) {
                    return Some(refusal);
                }
            }
            for key in ["HostName", "ChildName", "Target"] {
                if let Some(refusal) = object
                    .get(key)
                    .and_then(Value::as_str)
                    .and_then(refused_unless_empty)
                {
                    return Some(refusal);
                }
            }
            let mut ordered = object
                .get("OrderBy")
                .and_then(|order| order.get("Conditions"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .flat_map(|condition| strings(condition.get("Fields")));
            if let Some(refusal) = ordered.find_map(refused_unless_empty) {
                return Some(refusal);
            }
            let group_by = object.get("GroupBy");
            let mut grouped =
                strings(group_by.and_then(|group| group.get("Fields"))).chain(strings(group_by));
            if let Some(refusal) = grouped.find_map(refused) {
                return Some(refusal);
            }
            let mut arguments = object
                .get("Arguments")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|arguments| arguments.keys());
            if let Some(refusal) = arguments.find_map(|name| refused(name)) {
                return Some(refusal);
            }
            ["Fields", "Targets"]
                .into_iter()
                .filter_map(|key| object.get(key).and_then(Value::as_array))
                .flatten()
                .find_map(query_select_refusal)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_starts_with_a_letter_or_underscore_and_holds_letters_digits_and_underscores() {
        for name in ["a", "_", "_docID", "Users", "a_1", "A9"] {
            assert!(is_name(name), "{name}");
        }
        for name in [
            "", "1a", "a-b", "a b", "a.b", "é", "a\"b", "a)", "a{", "a\n", "a/b",
        ] {
            assert!(!is_name(name), "{name:?}");
        }
    }

    #[test]
    fn the_refusal_quotes_the_name() {
        assert_eq!(
            name_refusal("a b"),
            r#"Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "a b" does not."#
        );
        assert_eq!(
            name_refusal(""),
            r#"Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "" does not."#
        );
    }

    #[test]
    fn a_source_query_holds_names_at_every_depth() {
        use serde_json::json;

        let query = |inner: serde_json::Value| {
            json!({
                "Name": "Orders",
                "Alias": null,
                "Fields": [
                    {"Name": "total", "Alias": null},
                    {"Name": "items", "Alias": "lines", "Fields": [inner]},
                ],
            })
        };
        assert_eq!(
            query_select_refusal(&query(json!({"Name": "sku", "Alias": "code"}))),
            None
        );
        for (inner, bad) in [
            (
                json!({"Name": "sku", "Alias": "x } y: Orders { total"}),
                "x } y: Orders { total",
            ),
            (json!({"Name": "sku } z", "Alias": null}), "sku } z"),
            (
                json!({"Name": "tags", "Alias": null, "Fields": [{"Name": "a b"}]}),
                "a b",
            ),
            (json!("a b"), "a b"),
            (
                json!({"Name": "_sum", "Targets": [{"HostName": "items", "ChildName": "q r"}]}),
                "q r",
            ),
            (
                json!({"Name": "items", "OrderBy": {"Conditions": [{"Fields": ["a-b"], "Direction": "ASC"}]}}),
                "a-b",
            ),
            (
                json!({"Name": "items", "GroupBy": {"Fields": ["a-b"]}}),
                "a-b",
            ),
            (
                json!({"Name": "bytes", "Arguments": {"offset": 1, "length: 2) } x": 1}}),
                "length: 2) } x",
            ),
        ] {
            assert_eq!(
                query_select_refusal(&query(inner.clone())),
                Some(name_refusal(bad)),
                "{inner}"
            );
        }
        assert_eq!(
            query_select_refusal(&json!({"Name": "Orders } x", "Fields": []})),
            Some(name_refusal("Orders } x"))
        );
    }

    #[test]
    fn a_definition_is_valid_only_with_names_for_the_collection_and_its_fields() {
        use crate::{CType, CollectionVersion, FieldDescription, FieldKind, SchemaError};

        let definition = |collection: &str, field: &str| {
            CollectionVersion::new(
                collection,
                "version",
                "collection",
                vec![FieldDescription::new(
                    "1",
                    field,
                    FieldKind::string(),
                    CType::LwwRegister,
                )],
            )
        };
        definition("Users", "name").validate().unwrap();
        for (collection, field, bad) in [
            ("Users", "nick } other { _docID", "nick } other { _docID"),
            ("Users", "", ""),
            ("Users Other", "name", "Users Other"),
            ("1Users", "name", "1Users"),
        ] {
            match definition(collection, field).validate() {
                Err(SchemaError::DefinitionValidation(message)) => {
                    assert_eq!(message, name_refusal(bad));
                }
                other => panic!("{collection:?} {field:?}: {other:?}"),
            }
        }
    }

    /// What a definition stores is checked whole: its own name, its fields',
    /// and the query of each of its sources, a downsample's as a view's.
    #[test]
    fn a_stored_definition_holds_names_only_in_each_of_its_parts() {
        use crate::{
            CType, CollectionVersion, FieldDescription, FieldKind, QuerySource, ScalarKind,
            SchemaError,
        };
        use serde_json::json;

        let valid = || {
            CollectionVersion::new(
                "Users",
                "version",
                "collection",
                vec![FieldDescription::new(
                    "1",
                    "name",
                    FieldKind::Scalar(ScalarKind::String),
                    CType::LwwRegister,
                )],
            )
        };
        let bad = "a } b { c";
        let source = |alias: &str| {
            QuerySource::new(
                json!({"Name": "Orders", "Fields": [{"Name": "total", "Alias": alias}]}),
            )
        };
        valid().validate_names().unwrap();

        let mut view = valid();
        view.query = Some(source("amount"));
        view.downsample_source = Some(source("amount"));
        view.validate_names().unwrap();

        let mut named = valid();
        named.name = bad.into();
        let mut field = valid();
        field.fields[0].name = bad.into();
        let mut query = valid();
        query.query = Some(source(bad));
        let mut downsample = valid();
        downsample.downsample_source = Some(source(bad));
        for (part, version) in [
            ("name", named),
            ("field", field),
            ("query", query),
            ("downsample", downsample),
        ] {
            match version.validate_names() {
                Err(SchemaError::DefinitionValidation(message)) => {
                    assert_eq!(message, name_refusal(bad), "{part}");
                }
                other => panic!("{part}: {other:?}"),
            }
        }

        // A placeholder holds the version a migration is registered for, which
        // has no name yet, and is not active.
        let mut placeholder = valid();
        placeholder.name = String::new();
        placeholder.is_placeholder = true;
        placeholder.is_active = false;
        placeholder.validate_names().unwrap();
        for (name, active) in [(bad, false), (bad, true), ("", true)] {
            let mut placeholder = placeholder.clone();
            placeholder.name = name.into();
            placeholder.is_active = active;
            match placeholder.validate_names() {
                Err(SchemaError::DefinitionValidation(message)) => {
                    assert_eq!(message, name_refusal(name), "{name:?} active={active}");
                }
                other => panic!("{name:?} active={active}: {other:?}"),
            }
        }
    }
}
