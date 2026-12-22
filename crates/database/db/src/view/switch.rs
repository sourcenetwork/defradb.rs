//! A build on a view-only peer: a switch (`defra.view.sync.view_only.role`,
//! `defra.view.sync.view_only.switch`). The role is decided in the
//! transaction that starts the build, from the definitions this node holds;
//! a switch never runs the view's query. Here it starts, is listed with what
//! it waits on, and the view keeps serving what it served; once it commits,
//! the network edge's pull loop fills and completes it (`switch_run`).

use std::sync::Arc;

use defra_core::{Action, ActionExecution, ActionStatus};
use schema::CollectionVersion;
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey};
use views::generation::{Generation, SwitchStart};
use views::role::{view_role, ViewRole};

use crate::database::action::{delete_refresh_records, stage_action_start};
use crate::error::Result;
use crate::txn::{DbTxn, LentTxn};

impl crate::database::DB {
    /// The collection versions that resolve a view's query on this node, read
    /// in `txn`: the active versions bound to a registered name.
    pub(crate) async fn held_collections(&self, txn: &DbTxn) -> Result<Vec<CollectionVersion>> {
        let registered = super::ops::registered_version_ids(txn).await?;
        Ok(self
            .get_all_collection_versions_with_txn(txn)
            .await?
            .into_iter()
            .filter(|collection| {
                collection.is_active && registered.contains(&collection.version_id)
            })
            .collect())
    }

    /// Splits `targets`, read in `txn` when their builds start, into the
    /// views this node maintains and those it is a view-only peer for
    /// (`defra.view.sync.view_only.role`). A view this node added (`added`
    /// names those of an `AddView`), or has served a rebuild of, stays
    /// maintained when it lacks a source, so its build fails as it did.
    pub(crate) async fn split_by_role(
        &self,
        txn: &LentTxn,
        targets: Vec<CollectionVersion>,
        added: &[String],
    ) -> Result<(Vec<CollectionVersion>, Vec<CollectionVersion>)> {
        let held = self.held_collections(txn).await?;
        let headstore = txn.headstore()?;
        let mut maintained = Vec::with_capacity(targets.len());
        let mut view_only = Vec::new();
        for view in targets {
            let role = match view_role(&view, &held)? {
                ViewRole::Maintains => ViewRole::Maintains,
                ViewRole::ViewOnly if added.contains(&view.collection_id) => ViewRole::Maintains,
                ViewRole::ViewOnly => {
                    let record = views::generation::read_record(&headstore, view.root_id).await?;
                    views::generation::role_without_sources(&record)
                }
            };
            match role {
                ViewRole::Maintains => maintained.push(view),
                ViewRole::ViewOnly => view_only.push(view),
            }
        }
        Ok((maintained, view_only))
    }

    /// Starts, in `txn`, the switch of `view` to its active definition, or
    /// joins the one of that definition already running, and records its
    /// action: `IN_PROGRESS`, waiting for a peer that serves the definition,
    /// with nothing pending (`defra.view.sync.view_only.switch_status`).
    pub(crate) async fn start_view_switch(
        self: &Arc<Self>,
        txn: &LentTxn,
        view: &CollectionVersion,
    ) -> Result<()> {
        let headstore = txn.headstore()?;
        let datastore = txn.datastore()?;
        let generation = Generation {
            id: self.allocate_view_generation().await?,
            version_id: view.version_id.clone(),
            role: ViewRole::ViewOnly,
        };
        let started =
            views::generation::start_switch(&headstore, &datastore, view.root_id, generation)
                .await?;
        self.on_switch_committed(txn, view, started.generation())?;
        let SwitchStart::Started(id) = started else {
            return Ok(());
        };
        views::tree::start(&headstore, view.root_id, id, view.view_storage).await?;
        let systemstore = txn.systemstore()?;
        delete_refresh_records(&systemstore, &view.collection_id).await?;
        let (action, subject) = (Action::REFRESH_DATASTORE, view.version_id.as_str());
        stage_action_start(&systemstore, &view.collection_id, action, subject).await?;
        let reason = views::switch_status::waiting_for_peer(&view.version_id);
        let pending = 0;
        systemstore
            .set(
                &ActionReasonKey::new(&view.collection_id, action, subject).bytes(),
                reason.as_bytes(),
            )
            .await?;
        systemstore
            .set(
                &ActionProgressKey::new(&view.collection_id, action, subject).bytes(),
                &views::switch_status::encode_pending(pending),
            )
            .await?;
        if let Some(bus) = self.event_bus().cloned() {
            let execution = ActionExecution {
                collection_id: view.collection_id.clone(),
                action,
                subject: subject.to_owned(),
                status: ActionStatus::IN_PROGRESS,
                reason,
                pending: Some(pending),
            };
            txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                bus.publish(events::Message::action_execution(execution));
            })))?;
        }
        Ok(())
    }

    /// Once `txn` commits, records the switch filling `generation` of `view`
    /// as running, so a refresh can wait on it, and has the network edge's
    /// pull loop run it.
    fn on_switch_committed(
        self: &Arc<Self>,
        txn: &LentTxn,
        view: &CollectionVersion,
        generation: u64,
    ) -> Result<()> {
        let db = Arc::clone(self);
        let replaced = views::Error::Abandoned {
            view: view.name.clone(),
            reason: views::AbandonReason::Activated(view.version_id.clone()),
        }
        .to_string();
        let (id, definition, root) = (
            view.collection_id.clone(),
            view.version_id.clone(),
            view.root_id,
        );
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            db.view_switches
                .started(&id, generation, &definition, &replaced);
            db.drive_view_switch(root);
        })))?;
        Ok(())
    }
}
