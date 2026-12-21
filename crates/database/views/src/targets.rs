//! Which views a refresh rebuilds.

use schema::{CollectionSelector, CollectionVersion};

use crate::error::{Error, Result};

/// Whether this collection version is a view whose cache can be rebuilt.
///
/// Embedded-only views are excluded, unlike Go: they cannot be queried.
pub fn is_refreshable_view(collection: &CollectionVersion) -> bool {
    collection.query.is_some() && collection.is_materialized && !collection.is_embedded_only
}

/// The views of `collections` a refresh with `options` rebuilds, or why it
/// refuses. `collections` holds every version when `options` needs all of
/// them, the active ones otherwise.
pub fn refresh_targets<'c>(
    collections: &'c [CollectionVersion],
    options: &CollectionSelector,
) -> Result<Vec<&'c CollectionVersion>> {
    // A direct version lookup that matches nothing is a caller mistake, not
    // an empty refresh. Go propagates that not-found error
    // (`internal/db/collection.go:211`).
    if let (true, Some(version_id)) = (options.resolves_by_version_lookup(), &options.version_id) {
        if !collections.iter().any(|col| &col.version_id == version_id) {
            return Err(Error::NoActiveVersion(version_id.clone()));
        }
    }
    if let Some(collection_id) = &options.collection_id {
        if !collections
            .iter()
            .any(|col| &col.collection_id == collection_id)
        {
            return Err(Error::NoActiveCollection(collection_id.clone()));
        }
    }

    let views: Vec<_> = collections
        .iter()
        .filter(|col| is_refreshable_view(col))
        .filter(|col| options.selects(col))
        .collect();

    // Go treats get_inactive as an inclusion selector. An active-only
    // result must therefore remain a valid no-op/success. Rust still
    // refuses an actually selected inactive view because the build
    // resolves its query against active schemas and would rebuild the
    // shared cache from the wrong definition.
    if let Some(view) = views.iter().find(|view| !view.is_active) {
        return Err(Error::InactiveRefresh(view.version_id.clone()));
    }
    Ok(views)
}
