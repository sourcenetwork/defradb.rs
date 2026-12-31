//! Which plain fields a type has.

use schema::CollectionVersion;

use crate::error::{QueryError, Result};
use crate::mapper::{Requestable, Select};

/// Whether `collection` has the field `name`, or every type has it.
pub(crate) fn field_exists_in(collection: &CollectionVersion, name: &str) -> bool {
    matches!(
        name,
        "_docID" | "_deleted" | "GROUP" | "__typename" | "_version"
    ) || collection.field_by_name(name).is_some()
}

/// Refuses a plain field `collection`, the type `type_name`, does not have.
pub(crate) fn validate_plain_fields(
    select: &Select,
    collection: &CollectionVersion,
    type_name: &str,
) -> Result<()> {
    for requestable in &select.fields {
        let Requestable::Field(field) = requestable else {
            continue;
        };
        // `_<relation>ID` has a check of its own, with an error for lists.
        let is_relation_id =
            field.name.starts_with('_') && field.name.ends_with("ID") && field.name.len() > 3;
        if !is_relation_id && !field_exists_in(collection, &field.name) {
            return Err(QueryError::undefined_field(&field.name, type_name));
        }
    }
    Ok(())
}
