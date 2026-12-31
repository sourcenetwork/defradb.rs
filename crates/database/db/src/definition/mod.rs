//! Collection definitions: schema loading, patching and lens migration.

#[allow(dead_code)]
pub(crate) mod lens;
pub mod loader;
pub mod migration;
pub mod patch;
pub(crate) mod version_index_repair;

/// The bytes a definition is stored as. Every definition a node stores as new
/// or makes active comes through here, so none whose names are not GraphQL
/// names is stored whichever way it arrived (a new collection or view, a patch
/// that updates a version in place, adds one or replaces one, a version made
/// active, a peer's definition or a backup import): they become query text.
///
/// Three kinds of write skip it, as they store no name a node has not held:
/// deactivating a version (on its own, as another's activation replaces it, or
/// as a patch replaces it), rewriting one only for its indexes (creating or
/// dropping one, or an encrypted index) or for a migration's edge, and the
/// inactive placeholder a migration makes, which is checked when it is made
/// active. A node that holds a version whose name is not valid can deactivate
/// it, reindex it or switch away from it; a patch of its collection is held to
/// the names of the version it makes, so it is refused until it leaves none.
pub(crate) fn stored_definition(version: &schema::CollectionVersion) -> crate::Result<Vec<u8>> {
    version.validate_names()?;
    serde_json::to_vec(version).map_err(|error| {
        crate::Error::collection_schema_json(
            format!(
                "failed to serialize schema version '{}'",
                version.version_id
            ),
            error,
        )
    })
}
