//! Commit-related introspection type builders.
//!
//! Supporting types for the Commit object and _commits query field,
//! matching Go's commits.go type definitions.

use super::schema_model::{
    EnumDef as Enum, EnumValueDef as EnumItem, FieldDef as Field, InputObjectDef as InputObject,
    InputValueDef as InputValue, ObjectDef as Object, TypeRef,
};

use super::descriptions as d;

macro_rules! null_field {
    ($name:expr, $ty:expr) => {
        Field::new($name, $ty)
    };
}

/// Build the Signature object type.
pub(super) fn build_signature_type() -> Object {
    Object::new("Signature")
        .description(d::COMMIT_SIGNATURE)
        .field(null_field!("identity", TypeRef::named("String")).description(d::SIGNATURE_IDENTITY))
        .field(null_field!("type", TypeRef::named("String")).description(d::SIGNATURE_TYPE))
        .field(null_field!("value", TypeRef::named("String")).description(d::SIGNATURE_VALUE))
}

/// Build the CommitsFilterArg input object.
pub(super) fn build_commits_filter_arg() -> InputObject {
    InputObject::new("CommitsFilterArg")
        .description(d::COMMITS_FILTER)
        .field(
            InputValue::new("_and", TypeRef::named_nn_list("CommitsFilterArg"))
                .description(d::AND_OPERATOR),
        )
        .field(
            InputValue::new("_or", TypeRef::named_nn_list("CommitsFilterArg"))
                .description(d::OR_OPERATOR),
        )
        .field(
            InputValue::new("fieldName", TypeRef::named("CommitsFieldNameFilterArg"))
                .description(d::COMMITS_FILTER_FIELD_NAME),
        )
        .field(
            InputValue::new("height", TypeRef::named("CommitsHeightFilterArg"))
                .description("Filter commits by height."),
        )
}

/// Build the CommitsFieldNameFilterArg input object.
pub(super) fn build_commits_field_name_filter_arg() -> InputObject {
    InputObject::new("CommitsFieldNameFilterArg")
        .description(d::COMMITS_FIELD_NAME_FILTER)
        .field(InputValue::new("_eq", TypeRef::named("String")).description(d::EQ_OPERATOR))
        .field(InputValue::new("_in", TypeRef::named_list("String")).description(d::IN_OPERATOR))
        .field(InputValue::new("_neq", TypeRef::named("String")).description(d::NEQ_OPERATOR))
        .field(InputValue::new("_nin", TypeRef::named_list("String")).description(d::NIN_OPERATOR))
}

/// Build the CommitsHeightFilterArg input object.
pub(super) fn build_commits_height_filter_arg() -> InputObject {
    InputObject::new("CommitsHeightFilterArg")
        .description("Filter commits by height.")
        .field(InputValue::new("_eq", TypeRef::named("Int")).description(d::EQ_OPERATOR))
        .field(InputValue::new("_geq", TypeRef::named("Int")).description(d::GEQ_OPERATOR))
        .field(InputValue::new("_gt", TypeRef::named("Int")).description(d::GT_OPERATOR))
        .field(InputValue::new("_in", TypeRef::named_list("Int")).description(d::IN_OPERATOR))
        .field(InputValue::new("_leq", TypeRef::named("Int")).description(d::LEQ_OPERATOR))
        .field(InputValue::new("_lt", TypeRef::named("Int")).description(d::LT_OPERATOR))
        .field(InputValue::new("_neq", TypeRef::named("Int")).description(d::NEQ_OPERATOR))
        .field(InputValue::new("_nin", TypeRef::named_list("Int")).description(d::NIN_OPERATOR))
}

/// Build the commitsOrderArg input object.
pub(super) fn build_commits_order_arg() -> InputObject {
    InputObject::new("commitsOrderArg")
        .description(d::ORDER_ARG)
        .field(InputValue::new("cid", TypeRef::named("Ordering")).description(d::COMMIT_CID))
        .field(InputValue::new("docID", TypeRef::named("Ordering")).description(d::COMMIT_DOC_ID))
        .field(InputValue::new("height", TypeRef::named("Ordering")).description(d::COMMIT_HEIGHT))
}

/// Build the commitFields enum.
pub(super) fn build_commit_fields_enum() -> Enum {
    Enum::new("commitFields")
        .description(d::COMMIT_FIELDS)
        .item(EnumItem::new("cid").description(d::COMMIT_CID))
        .item(EnumItem::new("docID").description(d::COMMIT_DOC_ID))
        .item(EnumItem::new("fieldName").description(d::COMMIT_FIELD_NAME))
        .item(EnumItem::new("height").description(d::COMMIT_HEIGHT))
}

/// Build the commitCountFieldArg enum.
pub(super) fn build_commit_count_field_arg() -> Enum {
    Enum::new("commitCountFieldArg")
        .description(d::COUNT)
        .item(EnumItem::new("heads").description(d::COMMIT_HEADS))
        .item(EnumItem::new("links").description(d::COMMIT_LINKS))
}

/// Build the CommitStatus enum, the values of `Commit.status`.
pub(super) fn build_commit_status_enum() -> Enum {
    defra_core::DocumentStatus::ALL.into_iter().fold(
        Enum::new("CommitStatus").description(d::COMMIT_STATUS),
        |status, value| {
            status.item(
                EnumItem::new(value.commit_status_name()).description(match value {
                    defra_core::DocumentStatus::Active => "The document exists.",
                    defra_core::DocumentStatus::Deleted => "The document has been deleted.",
                }),
            )
        },
    )
}

/// Build the commitNumericFieldArg enum.
pub(super) fn build_commit_numeric_field_arg() -> Enum {
    Enum::new("commitNumericFieldArg")
        .description("The commit fields an aggregate can read.")
        .item(EnumItem::new("delta").description(d::COMMIT_DELTA))
        .item(EnumItem::new("height").description(d::COMMIT_HEIGHT))
}
