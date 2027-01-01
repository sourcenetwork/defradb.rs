//! Which plain fields a type has.

use schema::CollectionVersion;

/// Whether `collection` has the field `name`, or every type has it.
pub(crate) fn field_exists_in(collection: &CollectionVersion, name: &str) -> bool {
    matches!(
        name,
        "_docID" | "_deleted" | "GROUP" | "__typename" | "_version"
    ) || collection.field_by_name(name).is_some()
}
