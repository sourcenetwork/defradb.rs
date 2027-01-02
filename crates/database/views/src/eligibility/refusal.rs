//! Why a view does not sync on this node, worded as
//! `defra.view.sync.eligibility.*` and `defra.view.sync.on_demand` give it.

use schema::{ViewSetting, ViewStorage};

use crate::grouping::ViewScope;

/// Why a view does not sync on this node, the first cause in the order
/// `defra.view.sync.eligibility` gives.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncRefusal {
    /// The view or one of its sources is private to this node.
    #[error("collection is local-only. Name: {collection}")]
    Local { collection: String },
    /// A source the view reads has a policy on this node
    /// (`defra.view.sync.eligibility.policy_refusal`).
    #[error(
        "view {view} cannot be synced yet: it reads {collection}, which has a policy; syncing \
         views over sources under a policy needs #3856"
    )]
    Policy {
        /// The view's name.
        view: String,
        /// The first source under a policy, in name order.
        collection: String,
    },
    /// The view's scope does not sync yet
    /// (`defra.view.sync.eligibility.scope_refusal`).
    #[error(
        "view {view} cannot be synced yet: its outputs are {}; only views whose every output \
         comes from one source document sync so far (#3647)",
        grouping(*.scope)
    )]
    Scope {
        /// The view's name.
        view: String,
        /// The scope of the view's active definition.
        scope: ViewScope,
    },
    /// The view's query reads another view
    /// (`defra.view.sync.eligibility.view_source_refusal`).
    #[error("view {view} does not sync: it reads the view {source_view}")]
    ViewSource {
        /// The view's name.
        view: String,
        /// The name of the view it reads.
        source_view: String,
    },
    /// The view's query reads a `@dagless` collection
    /// (`defra.view.sync.eligibility.dagless_source_refusal`).
    #[error("view {view} does not sync: it reads {collection}, which is @dagless")]
    DaglessSource {
        /// The view's name.
        view: String,
        /// The name of the collection it reads.
        collection: String,
    },
    /// The view is stored `Dagless` or `OnDemand` (`defra.view.sync.on_demand`).
    #[error(
        "view {view} does not sync: its ViewStorage is {}; set it to Materialized, with \
         @storage(mode: Materialized) or a patch",
        .storage.name()
    )]
    NotMaterialized {
        /// The view's name.
        view: String,
        /// How this node stores it.
        storage: ViewStorage,
    },
    /// A collection the served output was built from is gone from this node, or
    /// is another one now (`defra.view.sync.eligibility.built_sources`).
    #[error(
        "view {view} does not sync: the output it serves was built from collections this node \
         no longer holds as they were; refresh the view"
    )]
    SourcesReplaced {
        /// The view's name.
        view: String,
    },
    /// The view is truncated (`defra.view.sync.eligibility.truncated`).
    #[error("view {view} is truncated; it syncs again once a refresh or an activation completes")]
    Truncated {
        /// The view's name.
        view: String,
    },
}

impl SyncRefusal {
    /// Whether adding the view to the P2P or a replicator's collections is
    /// refused for this: every cause but a truncate, which a refresh or an
    /// activation clears with no call of the user's.
    pub fn refuses_add(&self) -> bool {
        !matches!(self, Self::Truncated { .. })
    }

    /// Whether this cause comes from the definitions this node holds, a
    /// source's policy, the active definition's scope or a source that is a
    /// view or `@dagless`, rather than from the view's storage on this node. Only these are logged when an
    /// activation makes a view ineligible
    /// (`defra.view.sync.eligibility.becomes_ineligible`).
    pub fn from_definitions(&self) -> bool {
        matches!(
            self,
            Self::Local { .. }
                | Self::Policy { .. }
                | Self::Scope { .. }
                | Self::ViewSource { .. }
                | Self::DaglessSource { .. }
        )
    }
}

/// How a view of `scope` groups its outputs, as the scope refusal names it.
pub fn grouping(scope: ViewScope) -> &'static str {
    match scope {
        ViewScope::Source => "one per source document",
        ViewScope::All => "computed together (All scope)",
        ViewScope::LensFn => "grouped by its lens's group export",
        ViewScope::GroupBy => "grouped by their groupBy values",
        ViewScope::HostTuple { .. } => "grouped by the documents their aggregates hang off",
        ViewScope::Host => "grouped by the document their aggregate hangs off",
        ViewScope::Root => "grouped by their root document",
    }
}
