//! Go's `GetCollections`: the collection versions a selector picks.

use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionSelector;
use schema::CollectionVersion;
use storage::corekv::Store;

use crate::error::{Error, Result};

/// The collection IDs `selector` targets among `versions`: `Some(id)` for a
/// resolved collection, `None` when the selector is unfiltered or names a
/// collection, ID or version that does not exist (which checks the node arm).
pub(crate) fn selector_access_targets(
    selector: &CollectionSelector,
    versions: &[CollectionVersion],
) -> Vec<Option<String>> {
    let mut targets = Vec::new();
    let mut seen = RapidHashSet::new();
    let mut push = |target: Option<String>| {
        if seen.insert(target.clone()) {
            targets.push(target);
        }
    };

    // Every version the selector will actually return must be authorized
    // before the response is built. A real version is checked on its own
    // collection. A placeholder (an inactive stub `set-migration` writes for a
    // version no build has produced) is checked on the collection it belongs
    // to when that collection has a real version among `versions` — a
    // destination placeholder carries its source collection's ID, and an
    // orphan one carries `ORPHAN_COLLECTION_ID`, which no real version has —
    // and otherwise on the node arm. So a caller that lists only collections
    // it owns keeps its result, and one that selects every collection it does
    // not own is refused rather than handed another collection's placeholders.
    let real_collection_ids: RapidHashSet<&str> = versions
        .iter()
        .filter(|v| !v.is_placeholder && !v.collection_id.is_empty())
        .map(|v| v.collection_id.as_str())
        .collect();
    // A placeholder belongs to a collection only while that collection has a
    // real version here; any other placeholder has no collection arm.
    let placeholder_target = |v: &CollectionVersion| {
        (!v.collection_id.is_empty() && real_collection_ids.contains(v.collection_id.as_str()))
            .then(|| v.collection_id.clone())
    };
    for v in versions.iter().filter(|v| selector.selects(v)) {
        if v.is_placeholder {
            push(placeholder_target(v).or(None));
        } else if !v.collection_id.is_empty() {
            push(Some(v.collection_id.clone()));
        } else {
            push(None);
        }
    }

    // Effective filter arms that matched nothing still require authorization
    // (against the resolved collection or the node arm), following
    // `CollectionSelector`'s precedence rules so an ignored `collection_id`
    // never adds an unrelated authorization target.
    if selector.resolves_by_version_lookup() {
        if let Some(version_id) = selector.version_id.as_deref() {
            let found = versions.iter().find(|v| v.version_id == version_id);
            match found {
                // A real version is checked on its own collection.
                Some(v) if !v.is_placeholder => {
                    push((!v.collection_id.is_empty()).then(|| v.collection_id.clone()))
                }
                // A placeholder the caller resolves directly is checked where
                // the placeholder belongs, exactly as the selection above
                // does, so an owner can name its own placeholder.
                Some(v) => push(placeholder_target(v).or(None)),
                None => push(None),
            }
        }
    } else if let Some(names) = selector.names.as_deref() {
        if names.is_empty() {
            push(None);
        } else {
            for name in names {
                let already_matched = versions
                    .iter()
                    .any(|v| v.name == *name && selector.selects(v) && !v.is_placeholder);
                if already_matched {
                    continue;
                }
                let mut matched_any = false;
                let mut matched_outside_id = false;
                for v in versions.iter().filter(|v| {
                    v.name == *name && !v.is_placeholder && (selector.get_inactive || v.is_active)
                }) {
                    // With an effective `collection_id`, only that collection
                    // is selected, so a name whose every version belongs to
                    // another collection adds no target and no node fallback.
                    let effective_id = selector
                        .applies_collection_id()
                        .then_some(selector.collection_id.as_deref())
                        .flatten();
                    if let Some(id) = effective_id {
                        if v.collection_id != id {
                            matched_outside_id = true;
                            continue;
                        }
                    }
                    matched_any = true;
                    if !v.collection_id.is_empty() {
                        push(Some(v.collection_id.clone()));
                    } else {
                        push(None);
                    }
                }
                if !matched_any && !matched_outside_id {
                    push(None);
                }
            }
        }
    }
    if selector.applies_collection_id() {
        if let Some(collection_id) = selector.collection_id.as_deref() {
            let exists = versions
                .iter()
                .any(|v| v.collection_id == collection_id && !v.is_placeholder);
            push(exists.then(|| collection_id.to_owned()));
        }
    }
    drop(push);
    if targets.is_empty() {
        targets.push(None);
    }
    targets
}

impl<S> crate::database::DB<S>
where
    S: Store + 'static,
{
    /// The committed collection versions `selector` picks for `context`'s
    /// caller, in Go's order (see [`CollectionSelector::select`]).
    pub async fn get_collections_as(
        &self,
        context: &defra_core::RequestContext,
        selector: &CollectionSelector,
    ) -> Result<Vec<CollectionVersion>> {
        // Inactive versions cost a scan of every stored version; a selector
        // that does not ask for them is answered from the active listing.
        let versions = match selector.needs_all_versions() {
            true => self.get_all_collection_versions().await?,
            false => self.get_active_collection_versions()?,
        };
        for target in selector_access_targets(selector, &versions) {
            self.check_collection_or_node_access_as(
                context,
                target.as_deref(),
                acp::nac::NodePermission::CollectionGet,
            )
            .await?;
        }
        select(versions, selector)
    }
}

/// [`CollectionSelector::select`], a lone version lookup's miss as Go's
/// not-found error.
pub(crate) fn select(
    versions: Vec<CollectionVersion>,
    selector: &CollectionSelector,
) -> Result<Vec<CollectionVersion>> {
    selector.select(versions).ok_or_else(|| {
        Error::CollectionVersionNotFound(selector.version_id.clone().unwrap_or_default())
    })
}
