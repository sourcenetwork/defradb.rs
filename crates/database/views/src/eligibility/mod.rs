//! Which views sync on this node (`defra.view.sync.eligibility`, modelled in
//! `proofs/tla/ViewEligibility.tla` and `proofs/lean/ViewEligibilityRule.lean`).
//!
//! A view syncs when, neither it nor any reached source is local, no source its query
//! reads has a policy, its active definition is Single scope and reads no
//! other view and no `@dagless` collection, it is stored `Materialized`, and it is not truncated. The first cause that applies, in that order, is
//! the one a refused call and the listing's `Sync` give.

mod refusal;
mod watch;

pub use refusal::{grouping, SyncRefusal};
pub use watch::{SyncCauses, SyncWatch};

use lens::TransformStore;
use schema::{CollectionVersion, ViewStorage};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::generation::Generation;
use crate::grouping::{ungrouped_source, view_scope, UngroupedSource};
use crate::reach::Reach;
use crate::role::ViewRole;

/// Whether `view` syncs on this node, and if not, why
/// (`ViewEligibilityRule.refusal`): `held` is the collection versions that
/// resolve queries here (the active versions bound to a registered name),
/// `lenses` holds the view's lens modules' declarations, and `truncated` is
/// the view's truncated mark. Nothing but this node's definitions decides
/// (`defra.view.sync.eligibility.own_definitions`).
pub async fn view_sync_eligibility(
    view: &CollectionVersion,
    held: &[CollectionVersion],
    lenses: &dyn TransformStore,
    truncated: bool,
) -> Result<Option<SyncRefusal>> {
    if let Some(refusal) = definition_refusal(view, held, lenses).await? {
        return Ok(Some(refusal));
    }
    if let Some(refusal) = storage_refusal(view) {
        return Ok(Some(refusal));
    }
    Ok(truncated.then(|| SyncRefusal::Truncated {
        view: view.name.clone(),
    }))
}

/// Why the view's storage on this node keeps it from syncing: only a
/// `Materialized` view has view blocks (`defra.view.sync.on_demand`).
pub fn storage_refusal(view: &CollectionVersion) -> Option<SyncRefusal> {
    (view.view_storage != ViewStorage::Materialized).then(|| SyncRefusal::NotMaterialized {
        view: view.name.clone(),
        storage: view.view_storage,
    })
}

/// The short IDs of the collections `view`'s query reads on this node,
/// sorted: what a build records as the sources of its output.
pub fn sources(view: &CollectionVersion, held: &[CollectionVersion]) -> Result<Vec<u32>> {
    let mut sources: Vec<u32> = Reach::of(select_of(view)?, held)
        .reached
        .iter()
        .map(|source| source.root_id)
        .collect();
    sources.sort_unstable();
    sources.dedup();
    Ok(sources)
}

/// Why the output `generation` holds of `definition` may not be sent: a
/// collection it was built from is not active here any more, or another one
/// has its name, so whether the documents behind the output had a policy can
/// no longer be read (`defra.view.sync.eligibility.built_sources`,
/// `proofs/tla/ViewBuiltSources.tla`). Output a peer sent has no sources here.
pub fn built_sources_refusal(
    definition: &CollectionVersion,
    generation: &Generation,
    held: &[CollectionVersion],
) -> Result<Option<SyncRefusal>> {
    let changed =
        generation.role == ViewRole::Maintains && generation.sources != sources(definition, held)?;
    Ok(changed.then(|| SyncRefusal::SourcesReplaced {
        view: definition.name.clone(),
    }))
}

fn select_of(view: &CollectionVersion) -> Result<&serde_json::Value> {
    Ok(&view
        .query
        .as_ref()
        .ok_or_else(|| Error::NotAView(view.name.clone()))?
        .query)
}

/// The causes the view definition `definition` gives by this node's own
/// definitions, before storage: the local view, the first local source reached,
/// then a source under a policy
/// (`defra.view.sync.eligibility.policy_refusal`), then a scope that does not
/// sync yet (`.scope_refusal`), then a source that is itself a view
/// (`.view_source_refusal`) or is `@dagless` (`.dagless_source_refusal`).
///
/// Every send, admit and pull-answer path asks this of the active definition
/// and of the definition of the generation it works on, the served one or the
/// one being built (`ViewEligibility`'s `GenOk`): a node serving output
/// computed from a source under a policy while it builds a definition that
/// reads none sends, takes and answers nothing of the served output
/// (`.served_source_under_policy`).
pub async fn definition_refusal(
    definition: &CollectionVersion,
    held: &[CollectionVersion],
    lenses: &dyn TransformStore,
) -> Result<Option<SyncRefusal>> {
    if definition.is_local {
        return Ok(Some(SyncRefusal::Local {
            collection: definition.name.clone(),
        }));
    }
    if let Some(refusal) = source_refusal(definition, held)? {
        return Ok(Some(refusal));
    }
    let scope = view_scope(definition, lenses).await?;
    if !scope.is_single() {
        return Ok(Some(SyncRefusal::Scope {
            view: definition.name.clone(),
            scope,
        }));
    }
    let view = definition.name.clone();
    Ok(
        ungrouped_source(definition, held).map(|source| match source {
            UngroupedSource::View(source) => SyncRefusal::ViewSource {
                view,
                source_view: source.name.clone(),
            },
            UngroupedSource::Dagless(source) => SyncRefusal::DaglessSource {
                view,
                collection: source.name.clone(),
            },
        }),
    )
}

/// Refuse local sources first, then the first source in name order with a policy
/// here (`ViewEligibilityRule.policyRefusal`): through the query's
/// relations, filters and aggregates, and through the query of a source that
/// is itself a view. A source is read at its active version, whose policy
/// every version of the collection shares, so documents a migration brings
/// up from an older version are under the same policy.
fn source_refusal(
    view: &CollectionVersion,
    held: &[CollectionVersion],
) -> Result<Option<SyncRefusal>> {
    let select = select_of(view)?;
    let mut pending = vec![select];
    let mut walked: Vec<&str> = vec![view.version_id.as_str()];
    let mut first: Option<&str> = None;
    while let Some(select) = pending.pop() {
        for source in Reach::of(select, held).reached {
            if walked.contains(&source.version_id.as_str()) {
                continue;
            }
            walked.push(&source.version_id);
            if source.is_local {
                return Ok(Some(SyncRefusal::Local {
                    collection: source.name.clone(),
                }));
            }
            if source.policy.is_some() && first.is_none_or(|first| source.name.as_str() < first) {
                first = Some(&source.name);
            }
            if let Some(query) = &source.query {
                pending.push(&query.query);
            }
        }
    }
    Ok(first.map(|collection| SyncRefusal::Policy {
        view: view.name.clone(),
        collection: collection.to_owned(),
    }))
}

/// The view listing's `Sync` (`defra.view.status.listing.fields`): whether
/// the view syncs, and the refusal's text when it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncStatus {
    /// Whether the view syncs on this node.
    #[serde(rename = "Eligible")]
    pub eligible: bool,
    /// Why it does not, empty when it does.
    #[serde(rename = "Reason")]
    pub reason: String,
}

impl SyncStatus {
    /// The status `refusal` gives, eligible when there is none.
    pub fn of(refusal: Option<&SyncRefusal>) -> Self {
        Self {
            eligible: refusal.is_none(),
            reason: refusal.map(ToString::to_string).unwrap_or_default(),
        }
    }
}
