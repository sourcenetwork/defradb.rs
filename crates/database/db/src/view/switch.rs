//! A build on a view-only peer: a switch (`defra.view.sync.view_only.role`,
//! `defra.view.sync.view_only.switch`). The role is decided in the
//! transaction that starts the build, from the definitions this node holds;
//! a switch never runs the view's query. Here it starts, is listed with what
//! it waits on, and the view keeps serving what it served; once it commits,
//! the network edge's pull loop fills and completes it (`switch_run`).

use std::sync::Arc;

use defra_core::{Action, ActionExecution, ActionStatus};
use schema::{CollectionVersion, ViewStorage};
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey};
use views::generation::{Generation, GenerationRecord, SwitchStart};
use views::role::{view_role, ViewRole};

use crate::database::action::{delete_refresh_records, is_switch_record, stage_action_start};
use crate::error::Result;
use crate::txn::{DbTxn, LentTxn};

/// The wait on a switch a transaction started or joined: set by the
/// transaction's commit, before the commit returns.
pub(crate) type StartedSwitch = Arc<regolith::sync::OnceCell<Arc<views::switch_wait::SwitchWait>>>;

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
    /// (`defra.view.sync.view_only.role`). A `Dagless` view does not sync, so
    /// this node builds it or its build fails with why
    /// (`defra.view.settings.storage.dagless`).
    pub(crate) async fn split_by_role(
        &self,
        txn: &LentTxn,
        targets: Vec<CollectionVersion>,
    ) -> Result<(Vec<CollectionVersion>, Vec<CollectionVersion>)> {
        let held = self.held_collections(txn).await?;
        let mut maintained = Vec::with_capacity(targets.len());
        let mut view_only = Vec::new();
        for view in targets {
            if view.view_storage == ViewStorage::Dagless {
                maintained.push(view);
                continue;
            }
            match view_role(&view, &held)? {
                ViewRole::Maintains => maintained.push(view),
                ViewRole::ViewOnly => view_only.push(view),
            }
        }
        Ok((maintained, view_only))
    }

    /// Whether a restart leaves `view` to the switch `record` names: a switch
    /// to its active definition runs and its action is still the switch's
    /// own. The switch goes on as it started, even where this node now holds
    /// every collection the view reads. A refresh asked for before the stop
    /// replaced that action with its own, and still decides the role anew.
    pub(crate) async fn resumes_switch(
        systemstore: &datastore::NamespaceView,
        view: &CollectionVersion,
        record: &GenerationRecord,
    ) -> Result<bool> {
        if views::generation::switch_to(record, &view.version_id).is_none() {
            return Ok(false);
        }
        is_switch_record(systemstore, &view.collection_id, &view.version_id).await
    }

    /// Starts, in `txn`, the switch of `view` to its active definition, or
    /// joins the one of that definition already running, and records its
    /// action: `IN_PROGRESS`, waiting for a peer that serves the definition,
    /// or refused by this node's definitions, with nothing pending
    /// (`defra.view.sync.view_only.switch_status`). A join keeps the switch's
    /// action, or writes it back where an explicit `RefreshViews` replaced it
    /// with its own. Returns where the switch's wait is once `txn` commits.
    pub(crate) async fn start_view_switch(
        self: &Arc<Self>,
        txn: &LentTxn,
        view: &CollectionVersion,
    ) -> Result<StartedSwitch> {
        let headstore = txn.headstore()?;
        let generation = Generation {
            id: self.allocate_view_generation().await?,
            version_id: view.version_id.clone(),
            role: ViewRole::ViewOnly,
            sources: Vec::new(),
        };
        let started = views::generation::start_switch(&headstore, view.root_id, generation).await?;
        let wait = self.on_switch_committed(txn, view, started.generation())?;
        let systemstore = txn.systemstore()?;
        match started {
            SwitchStart::Started(id) => {
                // A build the switch replaced has no task left to end it.
                self.sweep_view_generations_on_commit(&txn.datastore()?)
                    .await?;
                views::tree::start_active(&headstore, &systemstore, view, id).await?;
            }
            SwitchStart::Joined(_) => {
                if is_switch_record(&systemstore, &view.collection_id, &view.version_id).await? {
                    return Ok(wait);
                }
            }
        }
        delete_refresh_records(&systemstore, &view.collection_id).await?;
        let (action, subject) = (Action::REFRESH_DATASTORE, view.version_id.as_str());
        stage_action_start(&systemstore, &view.collection_id, action, subject).await?;
        let refusal = self
            .view_take_refusal_in(txn, view.root_id, &view.version_id)
            .await?;
        let reason = match refusal {
            Some(refusal) => views::switch_status::refused(&view.version_id, &refusal),
            None => views::switch_status::waiting_for_peer(&view.version_id),
        };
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
        Ok(wait)
    }

    /// Once `txn` commits, records the switch filling `generation` of `view`
    /// as running, so a refresh can wait on it, and has the network edge's
    /// pull loop run it.
    fn on_switch_committed(
        self: &Arc<Self>,
        txn: &LentTxn,
        view: &CollectionVersion,
        generation: u64,
    ) -> Result<StartedSwitch> {
        let started = StartedSwitch::default();
        let wait = Arc::clone(&started);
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
            let _ = wait.set(
                db.view_switches
                    .started(&id, generation, &definition, &replaced),
            );
            db.drive_view_switch(root);
        })))?;
        Ok(started)
    }
}
