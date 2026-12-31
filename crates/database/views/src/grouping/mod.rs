//! A view's scope: its query's, derived from the query's shape, combined
//! with its lens's net scope (`defra.view.grouping`, modelled in
//! `proofs/lean/ViewInputScope.lean`).
//!
//! Both come from the view definition alone, its stored select and its
//! lens's module declarations, so a view-only peer, which holds none of the
//! view's sources, decides a view's scope as a maintaining node does.

mod lens_scope;

pub use lens_scope::{check_view_lenses, lens_scope, warn_fn_mix, FnMix};
pub use query::view_shape::{QueryScope, QueryShape};

use lens::{SharedState, TransformStore};
use schema::CollectionVersion;
use serde_json::Value;

use crate::error::{Error, Result};

/// The kind of a view's output groups (`ViewInputScope.Kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewScope {
    /// One group per source document: a Single query and a Single lens.
    Source,
    /// One group per root document: relations without aggregates.
    Root,
    /// One group per document an aggregate hangs off.
    Host,
    /// One group per tuple of the documents aggregates hang off.
    HostTuple {
        /// How many selections hold aggregates.
        hosts: usize,
    },
    /// One group per combination of `groupBy` values.
    GroupBy,
    /// One group per value the lens's first module's `group` export returns.
    LensFn,
    /// One group, the whole view, refreshed in full.
    All,
}

impl ViewScope {
    /// Whether every output comes from one source document.
    pub fn is_single(self) -> bool {
        self == Self::Source
    }
}

/// The scope of a stored select.
pub fn query_scope(select: &Value) -> Result<QueryScope> {
    let shape = QueryShape::of(select).map_err(|_| Error::MissingSourceFields)?;
    Ok(shape.scope())
}

/// The view's scope from its query's and its lens's (`ViewInputScope.combine`,
/// `defra.view.grouping.combined`): All when either is, one group per lens
/// grouping ID for an `Fn` lens, and the query's key for a Single lens.
pub fn combine(query: QueryScope, lens: SharedState) -> ViewScope {
    match (query, lens) {
        (QueryScope::All, _) | (_, SharedState::All) => ViewScope::All,
        (_, SharedState::Fn) => ViewScope::LensFn,
        (QueryScope::Single, SharedState::Single) => ViewScope::Source,
        (QueryScope::Root, SharedState::Single) => ViewScope::Root,
        (QueryScope::Host, SharedState::Single) => ViewScope::Host,
        (QueryScope::HostTuple { hosts }, SharedState::Single) => ViewScope::HostTuple { hosts },
        (QueryScope::GroupBy, SharedState::Single) => ViewScope::GroupBy,
    }
}

/// The scope of a view with stored select `query` and lens `transform`,
/// whose declarations `lenses` holds.
pub async fn scope_of(
    query: &Value,
    transform: Option<&str>,
    lenses: &dyn TransformStore,
) -> Result<ViewScope> {
    let query = query_scope(query)?;
    let lens = lens_scope(transform, lenses).await?;
    Ok(combine(query, lens.net))
}

/// The scope of `view`'s active definition.
pub async fn view_scope(
    view: &CollectionVersion,
    lenses: &dyn TransformStore,
) -> Result<ViewScope> {
    let source = view
        .query
        .as_ref()
        .ok_or_else(|| Error::NotAView(view.name.clone()))?;
    scope_of(&source.query, source.transform.as_deref(), lenses).await
}

/// A source whose rows cannot be grouped by the document they came from, so a
/// stored view over it keeps plain rows whatever its scope.
#[derive(Debug, Clone, Copy)]
pub enum UngroupedSource<'held> {
    /// Another view: its rows do not say which documents they came from
    /// (`defra.view.grouping.view_source`, `ViewEligibilityRule.overView`).
    View(&'held CollectionVersion),
    /// A `@dagless` collection: its documents have no heads, so nothing
    /// records what an output was made from (`defra.dagless.query`,
    /// `ViewDaglessSource`).
    Dagless(&'held CollectionVersion),
}

/// The source `view`'s query reads, by `held`, the collection versions that
/// resolve queries here, when the view's outputs cannot be grouped by it.
pub fn ungrouped_source<'held>(
    view: &CollectionVersion,
    held: &'held [CollectionVersion],
) -> Option<UngroupedSource<'held>> {
    let name = view.query.as_ref()?.query.get("Name")?.as_str()?;
    let source = held.iter().find(|collection| collection.name == name)?;
    if source.query.is_some() {
        Some(UngroupedSource::View(source))
    } else if source.is_dagless {
        Some(UngroupedSource::Dagless(source))
    } else {
        None
    }
}

/// Reads the scope of view `name`'s definition received from a peer, once its
/// lens is local: each lens module's declaration is read and kept by
/// `lenses`, an invalid one is returned, and a lens that mixes `Fn` into All
/// scope is logged as at `AddView`.
pub async fn read_received_view(
    name: &str,
    query: &Value,
    transform: Option<&str>,
    lenses: &dyn TransformStore,
) -> Result<ViewScope> {
    let query = query_scope(query)?;
    let lens = lens_scope(transform, lenses).await?;
    if !lens.fn_mix.is_empty() {
        warn_fn_mix(&FnMix {
            view: name.to_string(),
            positions: lens.fn_mix,
        });
    }
    Ok(combine(query, lens.net))
}
