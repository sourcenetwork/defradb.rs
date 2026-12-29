//! The database's side of a running switch on a view-only peer
//! (`defra.view.sync.view_only.switch`, `proofs/tla/ViewSwitch.tla`): which
//! switches run, the tree a pull into one is compared with, its listed
//! status, its completion, and the refreshes waiting on it. The pull loop
//! itself, its peers and its backoff stay at the network edge, which calls
//! these on a database worker; each is one snapshot read or one transaction.

use std::sync::Arc;

use defra_core::view_block::GroupShape;
use defra_core::{Action, ActionExecution, ActionStatus};
use schema::CollectionVersion;
use storage::corekv::{Key, OnCommit};
use storage::keys::systemstore::{ActionProgressKey, ActionReasonKey};
use views::eligibility::SyncRefusal;
use views::generation::{running_switch, switch_abandoned, GenerationRecord};
use views::switch_wait::SwitchMark;
use views::sync::PullTarget;

use super::pull::LocalTree;
use crate::database::action::delete_refresh_records;
use crate::database::DB;
use crate::error::{Error, Result};

/// What runs a switch's pull: told when a switch starts or is joined, so a
/// pull loop runs for it (single-flight per view).
pub trait ViewSwitchDriver: Send + Sync {
    /// A switch of the view whose short ID is `view` runs.
    fn switch_started(&self, view: u32);

    /// A commit may have changed this node's definitions, and with them
    /// whether a running switch may pull or runs at all: each one looks again
    /// (`proofs/tla/ViewSwitchRefusal.tla`).
    fn definitions_changed(&self);
}

/// A switch that runs on this node.
#[derive(Clone, Debug)]
pub struct RunningSwitch {
    /// The view's short ID.
    pub view: u32,
    /// The view's collection ID, which its action and peers name it by.
    pub collection_id: String,
    /// The generation the switch fills.
    pub generation: u64,
    /// The view CID of the definition it switches to.
    pub definition: String,
    /// The kind and key form every group of that definition has.
    pub shape: GroupShape,
}

impl DB {
    /// Sets what runs switches' pulls, and tells it of every switch that
    /// runs already: one a restart interrupted, or one started before it was
    /// set. The database holds it weakly, as it holds the database: the
    /// caller keeps it alive for as long as it is to run switches.
    pub async fn set_view_switch_driver(&self, driver: &Arc<dyn ViewSwitchDriver>) -> Result<()> {
        self.view_switch_driver.store(Some(Arc::downgrade(driver)));
        for switch in self.running_view_switches().await? {
            driver.switch_started(switch.view);
        }
        Ok(())
    }

    /// Tells the switch driver, if one is set and alive, that a switch of
    /// `view` runs.
    pub(super) fn drive_view_switch(&self, view: u32) {
        if let Some(driver) = self
            .view_switch_driver
            .load_clone()
            .and_then(|driver| driver.upgrade())
        {
            driver.switch_started(view);
        }
    }

    /// Tells the switch driver, if one is set and alive, that definitions
    /// may have changed.
    pub(super) fn recheck_view_switches(&self) {
        if let Some(driver) = self
            .view_switch_driver
            .load_clone()
            .and_then(|driver| driver.upgrade())
        {
            driver.definitions_changed();
        }
    }

    /// Why this node's definitions let `switch` pull nothing, if they do: a
    /// source under a policy here, or a scope that does not sync yet
    /// (`defra.view.sync.view_only.switch_status`).
    pub async fn view_switch_refusal(&self, switch: &RunningSwitch) -> Result<Option<SyncRefusal>> {
        let txn = self.new_txn(true).await?;
        let refusal = self
            .view_take_refusal_in(&txn, switch.view, &switch.definition)
            .await;
        let _ = txn.discard();
        refusal
    }

    /// Every switch that runs on this node, from a snapshot read.
    pub async fn running_view_switches(&self) -> Result<Vec<RunningSwitch>> {
        let views: Vec<_> = self
            .get_all_active_collections_internal()?
            .into_iter()
            .filter(|view| view.query.is_some())
            .collect();
        let mut running = Vec::new();
        for view in &views {
            if let Some(switch) = self.view_switch_of(view).await? {
                running.push(switch);
            }
        }
        Ok(running)
    }

    /// The switch that runs for the view whose short ID is `view`, if one
    /// does, from a snapshot read.
    pub async fn running_view_switch(&self, view: u32) -> Result<Option<RunningSwitch>> {
        let found = self
            .get_all_active_collections_internal()?
            .into_iter()
            .find(|collection| collection.root_id == view && collection.query.is_some());
        match found {
            Some(collection) => self.view_switch_of(&collection).await,
            None => Ok(None),
        }
    }

    async fn view_switch_of(&self, view: &CollectionVersion) -> Result<Option<RunningSwitch>> {
        let record = self.view_record(view.root_id).await?;
        let Some(running) = running_switch(&record).cloned() else {
            return Ok(None);
        };
        Ok(Some(RunningSwitch {
            view: view.root_id,
            collection_id: view.collection_id.clone(),
            generation: running.id,
            shape: self.group_shape(view).await?,
            definition: running.version_id,
        }))
    }

    async fn view_record(&self, view: u32) -> Result<GenerationRecord> {
        let txn = self.new_txn(true).await?;
        let record = async {
            let headstore = txn.headstore()?;
            Ok::<_, Error>(views::generation::read_record(&headstore, view).await?)
        }
        .await;
        let _ = txn.discard();
        record
    }

    /// The tree a pull into `switch`'s generation is compared with: that
    /// generation's own, so every entry of the answer it does not hold yet
    /// differs, whatever the generation served holds. `None` once the switch
    /// no longer runs, or while this node's definitions refuse the view, so
    /// the answer pulls nothing.
    pub async fn view_switch_local(&self, switch: &RunningSwitch) -> Result<Option<LocalTree>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            let refusal = self
                .view_take_refusal_in(&txn, switch.view, &switch.definition)
                .await?;
            if refusal.is_some() {
                return Ok(None);
            }
            let headstore = txn.headstore()?;
            let record = views::generation::read_record(&headstore, switch.view).await?;
            if running_switch(&record).is_none_or(|running| running.id != switch.generation) {
                return Ok(None);
            }
            let target = PullTarget {
                compare: switch.generation,
                generations: vec![switch.generation],
            };
            let (nodes, tree) =
                views::tree::build_in_memory(&txn.datastore()?, switch.view, switch.generation)
                    .await?;
            Ok(Some(LocalTree {
                target,
                tree,
                nodes,
            }))
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// Lists `switch` with `reason` and `pending`
    /// (`defra.view.sync.view_only.switch_status`), in a transaction that
    /// writes nothing once the switch no longer runs, so a replaced switch's
    /// action never comes back, nor when it is listed so already.
    pub async fn set_view_switch_status(
        self: &Arc<Self>,
        switch: RunningSwitch,
        reason: String,
        pending: u64,
    ) -> Result<()> {
        let db = Arc::clone(self);
        let (switch, reason) = (Arc::new(switch), Arc::new(reason));
        self.transact_db_with_txn(move |txn| {
            let (db, switch, reason) = (db.clone(), switch.clone(), reason.clone());
            Box::pin(async move {
                let headstore = txn.headstore()?;
                let record = views::generation::read_record(&headstore, switch.view).await?;
                if running_switch(&record).is_none_or(|running| running.id != switch.generation) {
                    return Ok::<_, Error>(());
                }
                let systemstore = txn.systemstore()?;
                let (id, action, subject) = (
                    switch.collection_id.as_str(),
                    Action::REFRESH_DATASTORE,
                    switch.definition.as_str(),
                );
                let reason_key = ActionReasonKey::new(id, action, subject).bytes();
                let progress_key = ActionProgressKey::new(id, action, subject).bytes();
                let progress = views::switch_status::encode_pending(pending);
                let listed = systemstore.get(&reason_key).await?.as_deref()
                    == Some(reason.as_bytes())
                    && systemstore.get(&progress_key).await?.as_deref() == Some(&progress[..]);
                if listed {
                    return Ok(());
                }
                systemstore.set(&reason_key, reason.as_bytes()).await?;
                systemstore.set(&progress_key, &progress).await?;
                db.publish_switch_action(
                    txn,
                    &switch,
                    ActionStatus::IN_PROGRESS,
                    reason.to_string(),
                    Some(pending),
                )
            })
        })
        .await
    }

    /// Completes `switch`, whose generation covers every entry of a serving
    /// peer's answer: in one transaction its generation becomes the served
    /// one, its action is no longer listed, and once that commits every
    /// refresh waiting on it returns. Returns `false` when the switch no
    /// longer runs, and changes nothing.
    pub async fn complete_view_switch(self: &Arc<Self>, switch: RunningSwitch) -> Result<bool> {
        let db = Arc::clone(self);
        let switch = Arc::new(switch);
        self.transact_db_with_txn(move |txn| {
            let (db, switch) = (db.clone(), switch.clone());
            Box::pin(async move {
                let completed = views::generation::complete_switch(
                    &txn.headstore()?,
                    switch.view,
                    switch.generation,
                )
                .await?;
                if !completed {
                    return Ok::<_, Error>(false);
                }
                db.sweep_view_generations_on_commit(&txn.datastore()?)
                    .await?;
                delete_refresh_records(&txn.systemstore()?, &switch.collection_id).await?;
                db.publish_switch_action(
                    txn,
                    &switch,
                    ActionStatus::COMPLETED,
                    String::new(),
                    None,
                )?;
                let waits = Arc::clone(&db.view_switches);
                let (id, generation) = (switch.collection_id.clone(), switch.generation);
                txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    waits.end(&id, generation, Ok(()));
                })))?;
                Ok(true)
            })
        })
        .await
    }

    fn publish_switch_action(
        &self,
        txn: &crate::txn::LentTxn,
        switch: &RunningSwitch,
        status: ActionStatus,
        reason: String,
        pending: Option<u64>,
    ) -> Result<()> {
        let Some(bus) = self.event_bus().cloned() else {
            return Ok(());
        };
        let execution = ActionExecution {
            collection_id: switch.collection_id.clone(),
            action: Action::REFRESH_DATASTORE,
            subject: switch.definition.clone(),
            status,
            reason,
            pending,
        };
        txn.on_commit(OnCommit::OrderedAndWait(Box::new(move || {
            bus.publish(events::Message::action_execution(execution));
        })))
    }

    /// Ends the waits on switches that no longer run: a refresh waiting on
    /// one fails with why it was abandoned, unless the switch completed, or a
    /// rebuild of the same definition replaced it and completed, which it
    /// returns from
    /// (`defra.view.sync.view_only.second_activation`,
    /// `defra.view.sync.view_only.role`).
    pub(crate) async fn settle_view_switches(&self) {
        let views = match self.get_all_active_collections_internal() {
            Ok(views) => views,
            Err(error) => {
                tracing::warn!(%error, "could not read which view switches run");
                return;
            }
        };
        for view in views.iter().filter(|view| view.query.is_some()) {
            let Some(wait) = self
                .view_switches
                .running(&view.collection_id)
                .filter(|wait| !wait.ended())
            else {
                continue;
            };
            let record = match self.view_record(view.root_id).await {
                Ok(record) => record,
                Err(error) => {
                    tracing::warn!(%error, view = %view.name, "could not read a view's generations");
                    continue;
                }
            };
            let rebuilt = record.building.is_none()
                && record.serving.as_ref().is_some_and(|serving| {
                    serving.role == views::role::ViewRole::Maintains
                        && serving.version_id == wait.definition()
                        && !record.truncated
                });
            let completed = record
                .serving
                .as_ref()
                .is_some_and(|serving| serving.id == wait.generation());
            let outcome = if rebuilt || completed {
                Ok(())
            } else {
                match switch_abandoned(&record, &view.name, wait.generation()) {
                    Some(abandoned) => Err(abandoned.to_string()),
                    None => continue,
                }
            };
            self.view_switches
                .end(&view.collection_id, wait.generation(), outcome);
        }
    }

    /// What the switches of the views `ids` look like before a refresh
    /// starts or joins any, so [`Self::wait_view_switches`] waits only on
    /// the switches the refresh met.
    pub(crate) fn mark_view_switches(&self, ids: &[String]) -> Vec<SwitchMark> {
        ids.iter().map(|id| self.view_switches.mark(id)).collect()
    }

    /// Waits for the switches the views `ids` run, if any, to end: a
    /// refresh on a view-only peer returns once its full pull completes
    /// (`defra.view.sync.view_only.refresh`). `marks` are the views' switches
    /// before the refresh: one that had ended then is not waited on, and one
    /// that ended since returns its outcome at once. Nothing completes a
    /// switch once the database closes, so that ends the wait too
    /// (`proofs/tla/ViewSwitchWait.tla`).
    pub(crate) async fn wait_view_switches(
        &self,
        ids: &[String],
        marks: &[SwitchMark],
    ) -> Result<()> {
        self.settle_view_switches().await;
        for (id, mark) in ids.iter().zip(marks) {
            if let Some(wait) = self.view_switches.waited_on(id, *mark) {
                let ended = std::pin::pin!(wait.outcome());
                let closing = std::pin::pin!(self.closing());
                match futures::future::select(ended, closing).await {
                    futures::future::Either::Left((outcome, _)) => {
                        outcome.map_err(|error| Error::Other(error.to_string()))?;
                    }
                    futures::future::Either::Right(_) => return Err(Error::DatabaseClosed),
                }
            }
        }
        Ok(())
    }
}
