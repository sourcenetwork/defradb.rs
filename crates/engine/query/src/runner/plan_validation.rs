//! Select validation for query plans.

use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::mapper::{Filter, FilterOp, Requestable, Select};

use super::plan_formatting::format_graphql_conditions;

const BLOB_MEMBERS: [&str; 4] = ["hash", "size", "local", "bytes"];

/// The checks a root-level select passes before it runs or is explained:
/// the collection is root-queryable and [`validate_select_in`] accepts it.
pub(crate) fn validate_root_select(select: &Select, collection: &CollectionVersion) -> Result<()> {
    validate_root_select_in(select, collection, &[])
}

/// [`validate_root_select`] with the loaded collections, so a nested select's
/// filter and order are checked against the collection it reads.
pub(crate) fn validate_root_select_in(
    select: &Select,
    collection: &CollectionVersion,
    collections: &[CollectionVersion],
) -> Result<()> {
    if collection.is_embedded_only {
        return Err(QueryError::parse(format!(
            "Cannot query field \"{}\" on type \"Query\".",
            select.collection_name
        )));
    }
    validate_select_in(select, collection, collections)
}

/// The `_like`-family operator `key` names, if it names one.
fn pattern_operator(key: &str) -> Option<&'static str> {
    match key {
        "_like" => Some("_like"),
        "_ilike" => Some("_ilike"),
        "_nlike" => Some("_nlike"),
        "_nilike" => Some("_nilike"),
        _ => None,
    }
}

/// The field an alias names, when the selection gives one that renders that
/// key. `_alias` filters key on the alias, while a Blob is marked by field name.
fn aliased_field(key: &str, select: Option<&Select>) -> Option<String> {
    select?
        .fields
        .iter()
        .find_map(|requestable| match requestable {
            Requestable::Blob(blob) if blob.field.output_name() == key => {
                Some(blob.field.name.clone())
            }
            _ => None,
        })
}

/// The collection an aggregate target's filter reads: the select's own for a
/// plain or grouped aggregate, the related one for a relation aggregate. `None`
/// when that collection is not loaded, so the filter cannot be checked.
fn aggregate_filter_collection<'a>(
    select: &Select,
    host_name: &str,
    collection: &'a CollectionVersion,
    collections: &'a [CollectionVersion],
) -> Option<&'a CollectionVersion> {
    if host_name.is_empty()
        || host_name == "GROUP"
        || host_name == select.collection_name
        || host_name == collection.name
    {
        return Some(collection);
    }
    let host = collection.field_by_name(host_name)?;
    schema::related_collection(collection, &host.kind, collections)
}

/// A `_like`-family operator on a Blob field of `collection`, under `conditions`.
/// Inside an `_alias` block `select` resolves a render key to its field name;
/// elsewhere a key is already a field name.
fn blob_pattern_in(
    conditions: &serde_json::Map<String, serde_json::Value>,
    collection: &CollectionVersion,
    select: Option<&Select>,
) -> Option<QueryError> {
    blob_pattern_named(conditions, collection, select, false)
}

/// [`blob_pattern_in`], with `aliased` saying whether the keys are render keys.
fn blob_pattern_named(
    conditions: &serde_json::Map<String, serde_json::Value>,
    collection: &CollectionVersion,
    select: Option<&Select>,
    aliased: bool,
) -> Option<QueryError> {
    for (key, value) in conditions {
        // An `_alias` block keys on render keys, so the same walk runs over it.
        if key == "_alias" {
            if let Some(error) = value
                .as_object()
                .and_then(|inner| blob_pattern_named(inner, collection, select, true))
            {
                return Some(error);
            }
            continue;
        }
        match FilterOp::parse(key) {
            Some(FilterOp::And | FilterOp::Or) => {
                for item in value.as_array().into_iter().flatten() {
                    if let Some(error) = item
                        .as_object()
                        .and_then(|inner| blob_pattern_named(inner, collection, select, aliased))
                    {
                        return Some(error);
                    }
                }
            }
            Some(FilterOp::Not) => {
                if let Some(error) = value
                    .as_object()
                    .and_then(|inner| blob_pattern_named(inner, collection, select, aliased))
                {
                    return Some(error);
                }
            }
            Some(_) => {}
            Option::None => {
                let name = match aliased {
                    true => aliased_field(key, select).unwrap_or_else(|| key.clone()),
                    false => key.clone(),
                };
                // A Blob filters by identity; its members are not fields to compare.
                let Some(field) = collection.field_by_name(&name) else {
                    continue;
                };
                if !field.kind.is_blob() {
                    continue;
                }
                for (op, _) in value.as_object().into_iter().flatten() {
                    if let Some(operator) = pattern_operator(op) {
                        return Some(QueryError::blob_pattern_unsupported(
                            operator,
                            &collection.name,
                            &name,
                        ));
                    }
                }
            }
        }
    }
    Option::None
}

/// A Blob is selected by its members, each under its own name.
fn blob_members_in(select: &Select, collection: &CollectionVersion) -> Result<()> {
    for requestable in &select.fields {
        let Some(field) = collection
            .field_by_name(requestable.field_name())
            .filter(|field| field.kind.is_blob())
        else {
            continue;
        };
        match requestable {
            // A leaf select would answer the value whole and uncapped.
            Requestable::Field(_) => return Err(QueryError::blob_needs_subfields(&field.name)),
            Requestable::Select(nested) if nested.general_join.is_none() => {
                let names = || nested.fields.iter().map(Requestable::field_name);
                let unknown = names().find(|name| !BLOB_MEMBERS.contains(name));
                let alias = nested.fields.iter().find_map(|member| match member {
                    Requestable::Field(member) => member.alias.as_deref(),
                    _ => None,
                });
                if let (None, Some(alias)) = (unknown, alias) {
                    let field = format!("{}.{}", collection.name, field.name);
                    return Err(QueryError::blob_member_alias(&field, alias));
                }
                let unknown = unknown.or_else(|| names().next()).unwrap_or_default();
                return Err(QueryError::undefined_field(unknown, "Blob"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The Blob refusals a select owes: no pattern operator in its filter, no
/// order by a Blob, and the same for every aggregate target filter and child
/// select, which read other collections of their own.
pub(crate) fn blob_checks_in(
    select: &Select,
    collection: &CollectionVersion,
    collections: &[CollectionVersion],
) -> Result<()> {
    blob_members_in(select, collection)?;
    if let Some(filter) = select.filter.as_ref() {
        if let Some(error) = blob_pattern_in(filter.conditions(), collection, Some(select)) {
            return Err(error);
        }
    }
    if let Some(order_by) = select.order_by.as_ref() {
        for condition in &order_by.conditions {
            let Some(field_name) = condition.fields.first() else {
                continue;
            };
            if collection
                .field_by_name(field_name)
                .is_some_and(|field| field.kind.is_blob())
            {
                return Err(QueryError::blob_order_unsupported(
                    &collection.name,
                    field_name,
                ));
            }
        }
    }

    // An aggregate target's filter reads the collection the target names, which
    // for a relation aggregate is the related one.
    for requestable in &select.fields {
        let Requestable::Aggregate(agg) = requestable else {
            continue;
        };
        for target in &agg.targets {
            let Some(filter) = target.filter.as_ref() else {
                continue;
            };
            let Some(target_collection) =
                aggregate_filter_collection(select, &target.host_name, collection, collections)
            else {
                continue;
            };
            if let Some(error) = blob_pattern_in(filter.conditions(), target_collection, None) {
                return Err(error);
            }
        }
    }

    // A child select filters and orders its own collection, so it is checked
    // here rather than only when it executes; that is what `explain` sees.
    for requestable in &select.fields {
        let Requestable::Select(child) = requestable else {
            continue;
        };
        let target = if child.general_join.is_some() {
            collections
                .iter()
                .find(|loaded| loaded.name == child.collection_name)
        } else if child.field.name == "GROUP" {
            // The grouped documents are the host collection's own.
            Some(collection)
        } else {
            collection
                .field_by_name(&child.field.name)
                .filter(|field| field.kind.is_relation())
                .and_then(|field| schema::related_collection(collection, &field.kind, collections))
        };
        if let Some(target) = target {
            blob_checks_in(child, target, collections)?;
        }
    }

    Ok(())
}

/// Whether a select's validation can only be complete with the loaded
/// collections, which resolve a nested select's or a relation aggregate's
/// target.
pub(crate) fn validation_needs_collections(select: &Select) -> bool {
    select.fields.iter().any(|requestable| {
        matches!(
            requestable,
            Requestable::Select(_) | Requestable::Aggregate(_)
        )
    })
}

/// Validate that the select doesn't use unsupported features, with the loaded
/// collections, so a nested select's Blob filter and order are checked against
/// the collection it reads.
pub(crate) fn validate_select_in(
    select: &Select,
    collection: &CollectionVersion,
    collections: &[CollectionVersion],
) -> Result<()> {
    // Note: CID-based queries are now handled by execute_cid_query() before this validation

    // Note: Nested selections (relations) are now supported via the Planner

    // Helper to check if a field exists in the collection schema
    // Special fields: _docID (document ID), _group (groupBy results), __typename (GraphQL introspection),
    // _version (CRDT version metadata), _deleted (document deletion status)
    let field_exists = |name: &str| -> bool {
        name == "_docID"
            || name == "_deleted"
            || name == "GROUP"
            || name == "__typename"
            || name == "_version"
            || collection.fields.iter().any(|f| f.name == name)
    };

    // Validate that all requested simple fields exist in schema.
    // Skip _<relation>ID fields here; they are validated separately below
    // with a more specific error message for array relations.
    for requestable in &select.fields {
        if let Requestable::Field(field) = requestable {
            if !field_exists(&field.name) {
                let is_relation_id = field.name.starts_with('_')
                    && field.name.ends_with("ID")
                    && field.name.len() > 3;
                if !is_relation_id {
                    return Err(QueryError::unknown_field(format!(
                        "Cannot query field \"{}\" on type \"{}\".",
                        field.name, select.collection_name
                    )));
                }
            }
        }
    }

    // A Blob has no text for the pattern operators to match, and no order but
    // that of its storage, so both are refused rather than approximated.
    blob_checks_in(select, collection, collections)?;

    // graphql-go's ScalarLeafs rule (proofs/lean/JsonSubPathCut.lean, leaf rule).
    for requestable in &select.fields {
        if let Requestable::Select(nested) = requestable {
            if nested.general_join.is_some() {
                continue;
            }
            if has_nested_general_join(nested) {
                return Err(QueryError::parse(
                    "a general join is only supported on a top-level selection",
                ));
            }
            if let Some(field) = collection.field_by_name(&nested.field.name) {
                if !field.kind.is_relation() {
                    return Err(QueryError::sub_selection_on_leaf(
                        &field.name,
                        field.kind.graphql_type_name(),
                    ));
                }
            }
        }
    }

    // Go's schema gives an aggregate one argument per list field of the type,
    // so an argument naming no field of it fails GraphQL validation. A relation
    // name declared only on the other side (`@relation(name: ...)`) is not a field.
    for requestable in &select.fields {
        if let Requestable::Aggregate(agg) = requestable {
            for target in &agg.targets {
                let names_host = target.host_name.is_empty()
                    || target.host_name == "GROUP"
                    || target.host_name == select.collection_name
                    || collection.field_by_name(&target.host_name).is_some();
                if !names_host {
                    return Err(QueryError::invalid_argument(format!(
                        "Unknown argument \"{}\" on field \"{}\" of type \"{}\".",
                        target.host_name,
                        agg.aggregate_type.as_str(),
                        select.collection_name
                    )));
                }
            }
        }
    }

    // Validate aggregate target fields exist in schema
    // Note: For relation-based aggregates (e.g., _sum(books: {field: score})),
    // the field belongs to the related collection, not the current one.
    // We skip validation here; it will be checked during execution.
    for requestable in &select.fields {
        if let Requestable::Aggregate(agg) = requestable {
            for target in &agg.targets {
                if let Some(ref field_name) = target.field_name {
                    // Skip validation for:
                    // 1. Relation-based aggregates (non-empty host_name that's a relation field)
                    // 2. _group aggregates (host_name is "GROUP") - targets grouped results
                    // 3. Nested aggregates (field_name starts with "_") - targets other aggregate results
                    let is_relation_aggregate = !target.host_name.is_empty()
                        && collection.fields.iter().any(|f| f.name == target.host_name);
                    let is_group_aggregate = target.host_name == "GROUP";
                    let is_nested_aggregate = field_name.starts_with('_');

                    if !is_relation_aggregate
                        && !is_group_aggregate
                        && !is_nested_aggregate
                        && !field_exists(field_name)
                    {
                        return Err(QueryError::unknown_field(format!(
                            "aggregate target field '{}' not found in collection '{}'",
                            field_name, select.collection_name
                        )));
                    }
                }
            }
        }
    }

    // Reject _<relation>ID fields that reference array (one-to-many) relations
    // or that don't correspond to any known relation.
    // For example, if Author has `published: [Book]`, then `_publishedID` does not exist
    // because the FK is on the Book side (_authorID), not the Author side.
    // Go catches this at the GraphQL schema validation level; we catch it here.
    for requestable in &select.fields {
        if let Requestable::Field(field) = requestable {
            if field.name.starts_with('_') && field.name.ends_with("ID") && field.name.len() > 3 {
                if field_exists(&field.name) {
                    continue;
                }
                let is_group_by_field = select
                    .group_by
                    .as_ref()
                    .map(|group_by| group_by.fields.contains(&field.name))
                    .unwrap_or(false);
                let relation_name = &field.name[1..field.name.len() - 2];
                if let Some(rel_field) = collection.field_by_name(relation_name) {
                    if rel_field.kind.is_relation() && rel_field.kind.is_array() {
                        if is_group_by_field {
                            return Err(QueryError::parse(format!(
                                "Argument \"groupBy\" has invalid value [{}].\nIn element #1: Expected type \"{}Field\", found {}.",
                                field.name, select.collection_name, field.name
                            )));
                        }
                        return Err(QueryError::unknown_field(format!(
                            "Cannot query field \"{}\" on type \"{}\". ",
                            field.name, select.collection_name
                        )));
                    }
                } else {
                    return Err(QueryError::unknown_field(format!(
                        "Cannot query field \"{}\" on type \"{}\".",
                        field.name, select.collection_name
                    )));
                }
            }
        }
    }

    // Validate GROUP BY fields exist in schema and are groupable
    if let Some(ref group_by) = select.group_by {
        for field_name in &group_by.fields {
            if !field_exists(field_name) {
                return Err(QueryError::parse(format!(
                    "Argument \"groupBy\" has invalid value [{}].\nIn element #1: Expected type \"{}Field\", found {}.",
                    field_name, select.collection_name, field_name
                )));
            }
            // Reject array relation fields (one-to-many) - can't group by a list value
            if let Some(field) = collection.field_by_name(field_name) {
                if field.kind.is_object() && field.kind.is_array() {
                    return Err(QueryError::parse(format!(
                        "cannot group by array or object field. Field: {}",
                        field_name
                    )));
                }
            }
        }

        // Validate that non-special fields selected at group level are in the groupBy list
        for requestable in &select.fields {
            match requestable {
                Requestable::Field(field) => {
                    let name = field.name.as_str();
                    // Skip special fields
                    if name == "_docID" || name == "GROUP" || name == "__typename" {
                        continue;
                    }
                    if !group_by.allows_field(name) {
                        return Err(QueryError::parse(
                            "cannot select a non-group-by field at group-level",
                        ));
                    }
                }
                Requestable::Blob(_) => {}
                Requestable::Select(nested) => {
                    if nested.general_join.is_some() {
                        continue;
                    }
                    let name = nested.field.name.as_str();
                    if name != "GROUP" && !group_by.allows_select(name) {
                        return Err(QueryError::parse(
                            "cannot select a non-group-by field at group-level",
                        ));
                    }
                }
                Requestable::Aggregate(_) => {
                    // Aggregates are allowed at group level
                }
                Requestable::Similarity(_) => {
                    // Similarity is allowed at group level
                }
                Requestable::FullTextSearch(_) => {
                    // Full-text search is allowed at group level
                }
            }
        }
    }

    // Validate _group references only appear within groupBy context
    let has_group_by = select.group_by.is_some();
    for requestable in &select.fields {
        // Check for _count(_group: {}) or similar aggregates referencing _group
        if let Requestable::Aggregate(agg) = requestable {
            for target in &agg.targets {
                if target.host_name == "GROUP" && !has_group_by {
                    return Err(QueryError::parse(
                        "_group may only be referenced when within a groupBy request",
                    ));
                }
            }
        }

        // Check for _group references inside nested _group selections
        if let Requestable::Select(nested) = requestable {
            if nested.field.name == "GROUP" {
                for inner in &nested.fields {
                    if let Requestable::Aggregate(inner_agg) = inner {
                        for target in &inner_agg.targets {
                            if target.host_name == "GROUP" && nested.group_by.is_none() {
                                return Err(QueryError::parse(
                                    "_group may only be referenced when within a groupBy request",
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    // Validate bare aggregates have a property to aggregate
    for requestable in &select.fields {
        if let Requestable::Aggregate(agg) = requestable {
            if agg.targets.is_empty() {
                return Err(QueryError::parse(
                    "aggregate must be provided with a property to aggregate",
                ));
            }
        }
    }

    // Validate top-level filter field names exist in schema, including the
    // filters of aggregates over this collection itself.
    if let Some(ref filter) = select.filter {
        validate_filter_fields(filter, &field_exists)?;
    }
    for requestable in &select.fields {
        if let Requestable::Aggregate(agg) = requestable {
            for target in &agg.targets {
                if target.host_name == select.collection_name {
                    if let Some(ref filter) = target.filter {
                        validate_filter_fields(filter, &field_exists)?;
                    }
                }
            }
        }
    }

    Ok(())
}

fn validate_filter_fields(
    filter: &Filter,
    field_exists: &dyn ValidateFilterFieldsCallback,
) -> Result<()> {
    for key in filter.conditions().keys() {
        // Skip logical operators and special filter directives
        if key == "_and" || key == "_or" || key == "_not" || key == "_alias" {
            continue;
        }
        if !field_exists(key) {
            let filter_repr = format_graphql_conditions(filter.conditions());
            return Err(QueryError::parse(format!(
                "Argument \"filter\" has invalid value {}.\nIn field \"{}\": Unknown field.",
                filter_repr, key
            )));
        }
    }
    Ok(())
}

trait ValidateFilterFieldsCallback: Fn(&str) -> bool {}

impl<CallbackImplementation> ValidateFilterFieldsCallback for CallbackImplementation where
    CallbackImplementation: Fn(&str) -> bool + ?Sized
{
}

/// Whether a `_join` sits anywhere below this relation selection.
fn has_nested_general_join(select: &Select) -> bool {
    select.fields.iter().any(|field| match field {
        Requestable::Select(nested) => {
            nested.general_join.is_some() || has_nested_general_join(nested)
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::mapper::{GroupBy, OrderBy, OrderCondition};
    use schema::{CollectionVersion, FieldDescription, FieldKind};

    #[test]
    fn group_by_array_relation_returns_go_mapper_error() {
        let collection = CollectionVersion::new(
            "Author",
            "author-version",
            "author-id",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "published",
                    FieldKind::relation("Book", true),
                    schema::CType::LwwRegister,
                ),
            ],
        );
        let mut select = Select::new("Author");
        select.group_by = Some(GroupBy::new(vec!["published".to_string()]));

        let err = validate_select_in(&select, &collection, &[]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "parse error: cannot group by array or object field. Field: published"
        );
    }

    #[test]
    fn sub_selection_on_scalar_returns_go_scalar_leafs_error() {
        let collection = CollectionVersion::new(
            "jsonBlob",
            "json-version",
            "json-id",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new(
                    "2",
                    "jsonField",
                    FieldKind::json(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("3", "name", FieldKind::string(), schema::CType::LwwRegister),
            ],
        );
        let cases = [
            (
                "jsonField",
                "Field \"jsonField\" of type \"JSON\" must not have a sub selection.",
            ),
            (
                "name",
                "Field \"name\" of type \"String\" must not have a sub selection.",
            ),
        ];
        for (field, expected) in cases {
            let nested = Select::new(field)
                .with_field_name(field)
                .with_field(crate::mapper::Field::new("i"));
            let select = Select::new("jsonBlob").with_select(nested);

            let err = validate_select_in(&select, &collection, &[]).unwrap_err();

            assert_eq!(err.to_string(), expected);
        }
    }

    #[test]
    fn a_blob_field_naming_another_member_is_the_unknown_member_error() {
        let collection = CollectionVersion::new(
            "Recording",
            "v1",
            "recording",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "audio", FieldKind::blob(), schema::CType::LwwRegister),
            ],
        );
        let nested = Select::new("audio")
            .with_field_name("audio")
            .with_field(crate::mapper::Field::new("sha256"));
        let select = Select::new("Recording").with_select(nested);

        let err = validate_select_in(&select, &collection, &[]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "Cannot query field \"sha256\" on type \"Blob\"."
        );
    }

    fn recording() -> CollectionVersion {
        CollectionVersion::new(
            "Recording",
            "v1",
            "recording",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "audio", FieldKind::blob(), schema::CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "title",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                ),
            ],
        )
    }

    fn message(conditions: serde_json::Value) -> String {
        let collection = recording();
        let filter = Filter::from_conditions(conditions.as_object().unwrap().clone());
        let select = Select::new("Recording").with_filter(filter);
        validate_select_in(&select, &collection, &[])
            .unwrap_err()
            .to_string()
    }

    #[test]
    #[mantra_macros::req_test("defra.blob.filter.like")]
    fn a_pattern_operator_on_a_blob_field_is_refused_by_name() {
        for operator in ["_like", "_ilike", "_nlike", "_nilike"] {
            let text = message(serde_json::json!({ "audio": { operator: "%FF99%" } }));
            assert_eq!(
                text,
                format!("{operator} is not supported on a Blob field. Field: Recording.audio")
            );
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.blob.filter.like")]
    fn a_pattern_operator_on_a_blob_field_is_refused_under_and() {
        let text = message(serde_json::json!({
            "_and": [{ "title": { "_eq": "talk" } }, { "audio": { "_like": "%FF99%" } }]
        }));
        assert_eq!(
            text,
            "_like is not supported on a Blob field. Field: Recording.audio"
        );
    }

    #[test]
    fn a_pattern_operator_on_another_field_is_served() {
        let collection = recording();
        let filter = Filter::from_conditions(
            serde_json::json!({ "title": { "_like": "%talk%" } })
                .as_object()
                .unwrap()
                .clone(),
        );
        let select = Select::new("Recording").with_filter(filter);
        validate_select_in(&select, &collection, &[]).expect("a String field has a text form");
    }

    #[test]
    #[mantra_macros::req_test("defra.blob.filter.order")]
    fn ordering_by_a_blob_field_is_refused_by_name() {
        let collection = recording();
        let order_by = OrderBy::new().with_condition(OrderCondition::new(
            "audio",
            crate::mapper::OrderDirection::Asc,
        ));
        let select = Select::new("Recording")
            .with_field(crate::mapper::Field::new("title"))
            .with_order(order_by);

        let err = validate_select_in(&select, &collection, &[]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "ordering is not supported on a Blob field. Field: Recording.audio"
        );
    }

    #[test]
    fn ordering_by_another_field_is_served() {
        let collection = recording();
        let order_by = OrderBy::new().with_condition(OrderCondition::new(
            "title",
            crate::mapper::OrderDirection::Asc,
        ));
        let select = Select::new("Recording")
            .with_field(crate::mapper::Field::new("title"))
            .with_order(order_by);
        validate_select_in(&select, &collection, &[]).expect("a String field has an order");
    }
}
