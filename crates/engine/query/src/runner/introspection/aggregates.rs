use std::sync::Arc;

use super::schema_model::{
    EnumDef as Enum, EnumValueDef as EnumItem, InputObjectDef as InputObject,
    InputValueDef as InputValue, TypeDef as Type, TypeRef,
};
use crate::date_maths::{has_date_field, is_date_field, DurationUnit, UTC_NOW};
use schema::{CollectionVersion, FieldDescription, FieldKind, ScalarArrayKind};

/// Build aggregate selector input types and register them for a collection.
/// Returns the types to register.
pub(super) fn build_aggregate_types_for_collection(
    collection: &CollectionVersion,
    similarity_targets: &[&FieldDescription],
    unit_type: &str,
) -> Vec<Type> {
    let coll_name = &collection.name;
    let mut types = Vec::new();

    // {Collection}__CountSelector: filter, groupBy, limit, offset
    let count_selector = InputObject::new(format!("{}__CountSelector", coll_name))
        .field(
            InputValue::new("filter", TypeRef::named(format!("{}FilterArg", coll_name)))
                .description(super::descriptions::AGGREGATE_FILTER_ARG),
        )
        .field(
            InputValue::new(
                "groupBy",
                TypeRef::named_nn_list(format!("{}Field", coll_name)),
            )
            .description(super::descriptions::GROUP_BY_ARG),
        )
        .field(
            InputValue::new("limit", TypeRef::named("Int"))
                .description(super::descriptions::LIMIT_ARG),
        )
        .field(
            InputValue::new("offset", TypeRef::named("Int"))
                .description(super::descriptions::OFFSET_ARG),
        );
    types.push(count_selector.into());

    // {Collection}___version__CountSelector: limit, offset
    let version_count_selector =
        InputObject::new(format!("{}___version__CountSelector", coll_name))
            .field(
                InputValue::new("limit", TypeRef::named("Int"))
                    .description(super::descriptions::LIMIT_ARG),
            )
            .field(
                InputValue::new("offset", TypeRef::named("Int"))
                    .description(super::descriptions::OFFSET_ARG),
            );
    types.push(version_count_selector.into());

    // {Collection}__NumericSelector: field, filter, limit, offset, order
    // Build numeric fields enum
    let numeric_enum_name = format!("{}NumericFieldsArg", coll_name);
    // (Enum is registered separately)

    // A collection with a DateTime field may aggregate a duration instead of a field.
    let dated = has_date_field(collection);
    let mut numeric_selector = InputObject::new(format!("{}__NumericSelector", coll_name));
    if dated {
        numeric_selector = numeric_selector.field(InputValue::new(
            "duration",
            TypeRef::named(format!("{}__DurationSelector", coll_name)),
        ));
    }
    let numeric_selector = numeric_selector
        .field(InputValue::new(
            "field",
            if dated {
                TypeRef::named(&numeric_enum_name)
            } else {
                TypeRef::named_nn(&numeric_enum_name)
            },
        ))
        .field(
            InputValue::new("filter", TypeRef::named(format!("{}FilterArg", coll_name)))
                .description(super::descriptions::AGGREGATE_FILTER_ARG),
        )
        .field(
            InputValue::new("limit", TypeRef::named("Int"))
                .description(super::descriptions::LIMIT_ARG),
        )
        .field(
            InputValue::new("offset", TypeRef::named("Int"))
                .description(super::descriptions::OFFSET_ARG),
        )
        .field(
            InputValue::new(
                "order",
                TypeRef::named_list(format!("{}OrderArg", coll_name)),
            )
            .description(super::descriptions::ORDER_ARG),
        );
    types.push(numeric_selector.into());

    if dated {
        types.extend(date_types(collection, unit_type));
    }

    // Per-field selectors for inline arrays
    for field in &collection.fields {
        if let FieldKind::ScalarArray(arr) = &field.kind {
            let field_name = &field.name;

            // {Collection}__{field}__CountSelector
            let filter_type = match arr {
                // Non-nillable arrays [T!] use NotNull prefix
                ScalarArrayKind::BoolArray => "NotNullBooleanFilterArg",
                ScalarArrayKind::IntArray => "NotNullIntFilterArg",
                ScalarArrayKind::Float64Array => "NotNullFloat64FilterArg",
                ScalarArrayKind::Float32Array => "NotNullFloat32FilterArg",
                ScalarArrayKind::StringArray => "NotNullStringFilterArg",
                // Nillable arrays [T] use plain filter arg
                ScalarArrayKind::NillableBoolArray => "BooleanFilterArg",
                ScalarArrayKind::NillableIntArray => "IntFilterArg",
                ScalarArrayKind::NillableFloat64Array => "Float64FilterArg",
                ScalarArrayKind::NillableFloat32Array => "Float32FilterArg",
                ScalarArrayKind::NillableStringArray => "StringFilterArg",
                _ => "StringFilterArg",
            };

            let inline_count =
                InputObject::new(format!("{}__{}__CountSelector", coll_name, field_name))
                    .field(
                        InputValue::new("filter", TypeRef::named(filter_type))
                            .description(super::descriptions::AGGREGATE_FILTER_ARG),
                    )
                    .field(
                        InputValue::new("limit", TypeRef::named("Int"))
                            .description(super::descriptions::LIMIT_ARG),
                    )
                    .field(
                        InputValue::new("offset", TypeRef::named("Int"))
                            .description(super::descriptions::OFFSET_ARG),
                    );
            types.push(inline_count.into());

            // Numeric arrays also get NumericSelector
            let is_numeric = matches!(
                arr,
                ScalarArrayKind::IntArray
                    | ScalarArrayKind::Float64Array
                    | ScalarArrayKind::Float32Array
                    | ScalarArrayKind::NillableIntArray
                    | ScalarArrayKind::NillableFloat64Array
                    | ScalarArrayKind::NillableFloat32Array
            );
            if is_numeric {
                let inline_numeric =
                    InputObject::new(format!("{}__{}__NumericSelector", coll_name, field_name))
                        .field(
                            InputValue::new("filter", TypeRef::named(filter_type))
                                .description(super::descriptions::AGGREGATE_FILTER_ARG),
                        )
                        .field(
                            InputValue::new("limit", TypeRef::named("Int"))
                                .description(super::descriptions::LIMIT_ARG),
                        )
                        .field(
                            InputValue::new("offset", TypeRef::named("Int"))
                                .description(super::descriptions::OFFSET_ARG),
                        )
                        .field(
                            InputValue::new("order", TypeRef::named("Ordering"))
                                .description(super::descriptions::ORDER_ARG),
                        );
                types.push(inline_numeric.into());
            }
        }
    }

    // Similarity selectors for numeric array fields
    let mut metric_enum_registered = false;
    for field in similarity_targets.iter().copied() {
        if let FieldKind::ScalarArray(arr) = &field.kind {
            let is_numeric = matches!(
                arr,
                ScalarArrayKind::IntArray
                    | ScalarArrayKind::Float64Array
                    | ScalarArrayKind::Float32Array
                    | ScalarArrayKind::NillableIntArray
                    | ScalarArrayKind::NillableFloat64Array
                    | ScalarArrayKind::NillableFloat32Array
            );
            if is_numeric {
                let vector_type = match arr {
                    ScalarArrayKind::IntArray | ScalarArrayKind::NillableIntArray => "Int",
                    ScalarArrayKind::Float64Array | ScalarArrayKind::NillableFloat64Array => {
                        "Float64"
                    }
                    ScalarArrayKind::Float32Array | ScalarArrayKind::NillableFloat32Array => {
                        "Float32"
                    }
                    _ => unreachable!(),
                };
                let similarity_selector =
                    InputObject::new(format!("{}__{}__SimilaritySelector", coll_name, field.name))
                        .field(
                            InputValue::new("vector", TypeRef::named_nn_list_nn(vector_type))
                                .description(SIMILARITY_VECTOR_DESCRIPTION),
                        )
                        .field(InputValue::new(
                            "metric",
                            TypeRef::named("VectorDistanceMetric"),
                        ));
                types.push(similarity_selector.into());

                if !metric_enum_registered {
                    types.push(vector_distance_metric_enum().into());
                    metric_enum_registered = true;
                }
            }
        }
    }

    types
}

const SIMILARITY_VECTOR_DESCRIPTION: &str = "\nThe vector to compare the field's value against. It must have the same number of\n dimensions as the values stored in the field.\n";

/// The `VectorDistanceMetric` enum backing `metric` on every `SimilaritySelector`.
///
/// Go's name, so a query written against either runtime introspects the same
/// type. Built from `DistanceMetric::ALL`, so a new metric appears here without
/// another edit.
fn vector_distance_metric_enum() -> Enum {
    let mut enum_type = Enum::new("VectorDistanceMetric");
    for metric in schema::DistanceMetric::ALL {
        enum_type = enum_type.item(EnumItem::new(metric.as_str()));
    }
    enum_type
}

/// Build the numeric fields enum for a collection (used by NumericSelector).
pub(super) fn build_numeric_fields_enum(collection: &CollectionVersion) -> Enum {
    let type_name = format!("{}NumericFieldsArg", collection.name);
    let mut enum_type = Enum::new(&type_name);

    for field in &collection.fields {
        let is_numeric = field.kind.is_numeric();
        if is_numeric {
            enum_type = enum_type.item(EnumItem::new(&field.name));
        }
    }

    enum_type
}

/// The types a collection's date calculations are made of: the enums of the
/// fields they read, the selector of a duration, and the selector of `EARLIEST`
/// and `LATEST`.
fn date_types(collection: &CollectionVersion, unit_type: &str) -> Vec<Type> {
    let coll_name = &collection.name;
    let mut date_fields = Enum::new(format!("{coll_name}DateFieldsArg"));
    let mut duration_ends = Enum::new(format!("{coll_name}DurationArg"));
    for field in collection
        .fields
        .iter()
        .filter(|field| is_date_field(field))
    {
        date_fields = date_fields.item(EnumItem::new(&field.name));
        duration_ends = duration_ends.item(EnumItem::new(&field.name));
    }
    duration_ends = duration_ends.item(EnumItem::new(UTC_NOW));

    let duration_selector = InputObject::new(format!("{coll_name}__DurationSelector"))
        .field(InputValue::new(
            "from",
            TypeRef::named_nn(format!("{coll_name}DurationArg")),
        ))
        .field(InputValue::new(
            "to",
            TypeRef::named_nn(format!("{coll_name}DurationArg")),
        ))
        .field(InputValue::new("unit", TypeRef::named_nn(unit_type)));

    let date_selector = InputObject::new(format!("{coll_name}__DateSelector"))
        .field(InputValue::new(
            "field",
            TypeRef::named_nn(format!("{coll_name}DateFieldsArg")),
        ))
        .field(
            InputValue::new("filter", TypeRef::named(format!("{coll_name}FilterArg")))
                .description(super::descriptions::AGGREGATE_FILTER_ARG),
        )
        .field(
            InputValue::new("limit", TypeRef::named("Int"))
                .description(super::descriptions::LIMIT_ARG),
        )
        .field(
            InputValue::new("offset", TypeRef::named("Int"))
                .description(super::descriptions::OFFSET_ARG),
        )
        .field(
            InputValue::new("order", TypeRef::named_list(format!("{coll_name}OrderArg")))
                .description(super::descriptions::ORDER_ARG),
        );

    vec![
        date_fields.into(),
        duration_ends.into(),
        duration_selector.into(),
        date_selector.into(),
    ]
}

/// The name of the enum of duration units: `DurationUnit`, or the first of
/// `DurationUnit_`, `DurationUnit__`, ... when collections have the names before
/// it, since a type of the same name would replace the enum.
pub(super) fn duration_unit_name(collections: &[Arc<CollectionVersion>]) -> String {
    let mut name = "DurationUnit".to_string();
    while collections.iter().any(|collection| collection.name == name) {
        name.push('_');
    }
    name
}

/// The enum of duration units, registered once for every collection with a
/// DateTime field.
pub(super) fn duration_unit_enum(name: &str) -> Enum {
    DurationUnit::ALL
        .into_iter()
        .fold(Enum::new(name), |unit, value| {
            unit.item(EnumItem::new(value.as_str()))
        })
}
