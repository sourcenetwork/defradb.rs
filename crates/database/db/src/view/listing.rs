//! The view listing (`defra.view.status.listing`): every view with an
//! active version, in name order, with its build action and its status
//! (`defra.view.status.listing.fields`), every field read on one snapshot.

use defra_core::{ActionExecution, RequestContext};
use schema::CollectionVersion;
use serde::{Deserialize, Serialize};
use views::eligibility::SyncStatus;
use views::tree::{persisted_root, PersistedRoot};

use super::ViewError;
use crate::error::Result;
use crate::txn::DbTxn;

/// One view of the listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewListing {
    /// The view's active collection version.
    #[serde(rename = "Collection")]
    pub collection: CollectionVersion,
    /// Its running or failed build, or a completed action when none.
    #[serde(rename = "Execution")]
    pub execution: ActionExecution,
    /// What queries of it return and whether it syncs.
    #[serde(rename = "Status")]
    pub status: ViewStatus,
}

/// A view's `Status` in the listing (`defra.view.status.listing.fields`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewStatus {
    /// The view CID of the definition whose output queries return; none
    /// before a first build completes and for an `OnDemand` view; of a
    /// truncated view, the definition active at the truncate.
    #[serde(rename = "ServingDefinition")]
    pub serving_definition: Option<String>,
    /// The root hash of the tree over the view blocks queries return, in
    /// hexadecimal: nodes with equal roots serve the same blocks. None when
    /// the view holds no view blocks.
    #[serde(rename = "Root")]
    pub root: Option<String>,
    /// Whether the view is truncated and no build has ended that yet.
    #[serde(rename = "Truncated")]
    pub truncated: bool,
    /// Whether the view syncs on this node, and why not.
    #[serde(rename = "Sync")]
    pub sync: SyncStatus,
    /// Output groups of the served generation whose versions compete.
    #[serde(rename = "SplitGroups")]
    pub split_groups: u64,
    /// Versions received from peers and not admitted yet.
    #[serde(rename = "Staged")]
    pub staged: u64,
}

impl crate::database::DB {
    /// The view listing as `context` asks for it: every view with an active
    /// version, or only the one named `name`, which fails with
    /// `view '<name>' does not exist` when no view of that name has one.
    /// Needs `list-view`, decided on the listing's own snapshot.
    pub async fn list_views_as(
        &self,
        context: &RequestContext,
        name: Option<&str>,
    ) -> Result<Vec<ViewListing>> {
        let txn = self.new_txn(true).await?;
        let listed = async {
            self.check_node_access_in_txn(
                context,
                txn.acpstore()?,
                acp::nac::NodePermission::ViewList,
            )
            .await?;
            self.view_listing_in(&txn, name).await
        }
        .await;
        let _ = txn.discard();
        listed
    }

    async fn view_listing_in(&self, txn: &DbTxn, name: Option<&str>) -> Result<Vec<ViewListing>> {
        let catalogue = self.catalogue(txn).await?;
        let mut active: Vec<&CollectionVersion> = catalogue
            .versions
            .iter()
            .filter(|version| version.is_active && version.query.is_some())
            .filter(|version| !version.is_embedded_only)
            .filter(|version| name.is_none_or(|name| version.name == name))
            .collect();
        if let (Some(name), true) = (name, active.is_empty()) {
            return Err(ViewError::NotFound(name.to_owned()).into());
        }
        active.sort_by(|a, b| a.name.cmp(&b.name));
        let (headstore, datastore) = (txn.headstore()?, txn.datastore()?);
        let systemstore = txn.systemstore()?;
        let mut listed = Vec::with_capacity(active.len());
        for view in active {
            let record = views::generation::read_record(&headstore, view.root_id).await?;
            let serving = record.serving.as_ref().filter(|_| view.is_stored_view());
            let root = match serving {
                Some(serving) => persisted_root(&headstore, view.root_id, serving.id).await?,
                None => PersistedRoot::None,
            };
            let root = match root {
                PersistedRoot::Kept(root) => root.map(|root| root.to_string()),
                PersistedRoot::None => None,
            };
            let split_groups = match serving {
                Some(serving) => {
                    views::single::split_groups(&headstore, view.root_id, serving.id).await?
                }
                None => 0,
            };
            let serving = serving.map(|serving| serving.version_id.as_str());
            listed.push(ViewListing {
                collection: view.clone(),
                execution: crate::database::action::view_build_execution(&systemstore, view)
                    .await?,
                status: ViewStatus {
                    serving_definition: serving.map(str::to_owned),
                    root,
                    truncated: record.truncated,
                    sync: self
                        .view_sync_status_in(txn, &catalogue, view, serving)
                        .await?,
                    split_groups,
                    staged: views::sync::staged_count(&datastore, view.root_id).await?,
                },
            });
        }
        Ok(listed)
    }
}
