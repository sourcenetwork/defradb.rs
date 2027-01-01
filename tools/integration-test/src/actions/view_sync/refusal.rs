//! The refusals view sync names, as the requirements word them, so a step
//! expects a refusal by name rather than by retyping its text.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Why a node will not sync a view, or will not pull it with
/// `SyncDocuments`: `defra.view.sync.eligibility.*`, `defra.view.sync.on_demand`
/// and `defra.view.sync.pull.sync_documents`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewSyncRefusal {
    /// The view reads `collection`, which has a policy on this node.
    Policy { collection: String },
    /// The view's scope is not Single.
    Scope { grouping: ViewGrouping },
    /// The view reads `source`, another view.
    ViewSource { source: String },
    /// The view reads `collection`, which is `@dagless`.
    DaglessSource { collection: String },
    /// The view is stored as `storage`, `Dagless` or `OnDemand`.
    NotMaterialized { storage: String },
    /// A collection the served output was built from is gone or replaced; only
    /// the listing's `Sync` gives this text.
    SourcesReplaced,
    /// The view is truncated; only the listing's `Sync` gives this text.
    Truncated,
    /// `SyncDocuments` named the view with docIDs.
    SyncedWhole,
    /// This node maintains the view.
    MaintainedHere,
    /// A pull whose timeout passed before it admitted anything.
    Timeout,
}

/// How a view that is not Single scope groups its outputs, as
/// `defra.view.sync.eligibility.scope_refusal` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ViewGrouping {
    All,
    LensGroup,
    GroupBy,
    AggregateHosts,
    AggregateHost,
    RootDocument,
}

impl ViewGrouping {
    fn text(self) -> &'static str {
        match self {
            Self::All => "computed together (All scope)",
            Self::LensGroup => "grouped by its lens's group export",
            Self::GroupBy => "grouped by their groupBy values",
            Self::AggregateHosts => "grouped by the documents their aggregates hang off",
            Self::AggregateHost => "grouped by the document their aggregate hangs off",
            Self::RootDocument => "grouped by their root document",
        }
    }
}

impl ViewSyncRefusal {
    /// The refusal's text for view `view`.
    pub fn text(&self, view: &str) -> String {
        match self {
            Self::Policy { collection } => format!(
                "view {view} cannot be synced yet: it reads {collection}, which has a policy; \
                 syncing views over sources under a policy needs #3856"
            ),
            Self::Scope { grouping } => format!(
                "view {view} cannot be synced yet: its outputs are {}; only views whose every \
                 output comes from one source document sync so far (#3647)",
                grouping.text()
            ),
            Self::ViewSource { source } => {
                format!("view {view} does not sync: it reads the view {source}")
            }
            Self::DaglessSource { collection } => {
                format!("view {view} does not sync: it reads {collection}, which is @dagless")
            }
            Self::NotMaterialized { storage } => format!(
                "view {view} does not sync: its ViewStorage is {storage}; set it to Materialized, \
                 with @storage(mode: Materialized) or a patch"
            ),
            Self::SourcesReplaced => format!(
                "view {view} does not sync: the output it serves was built from collections this \
                 node no longer holds as they were; refresh the view"
            ),
            Self::Truncated => format!(
                "view {view} is truncated; it syncs again once a refresh or an activation completes"
            ),
            Self::SyncedWhole => {
                format!("view {view} is synced whole: SyncDocuments takes no docIDs for a view")
            }
            Self::MaintainedHere => format!(
                "view {view} is maintained on this node, which takes no other node's versions of \
                 it yet"
            ),
            Self::Timeout => "timeout while syncing doc".to_owned(),
        }
    }

    /// The view listing's `Sync` for a view this refusal keeps from syncing.
    pub fn listing_sync(&self, view: &str) -> Value {
        json!({"Eligible": false, "Reason": self.text(view)})
    }
}

/// The view listing's `Sync` for an eligible view.
pub fn eligible_sync() -> Value {
    json!({"Eligible": true, "Reason": ""})
}

/// The reason a receiver gives for refusing a direct push of a view version
/// (`defra.view.sync.push.refusal`), and the `reason` label of the counter
/// `defradb.view.push.refused`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewPushRefusal {
    #[default]
    ViewNotSyncable,
    ViewMaintainedHere,
    ViewDefinitionNotServed,
    ViewBlockInvalid,
}

impl ViewPushRefusal {
    /// The name the refusal and the counter's label carry.
    pub fn name(self) -> &'static str {
        match self {
            Self::ViewNotSyncable => "ViewNotSyncable",
            Self::ViewMaintainedHere => "ViewMaintainedHere",
            Self::ViewDefinitionNotServed => "ViewDefinitionNotServed",
            Self::ViewBlockInvalid => "ViewBlockInvalid",
        }
    }
}
