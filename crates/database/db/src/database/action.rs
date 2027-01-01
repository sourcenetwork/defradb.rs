use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use rapidhash::{HashMapExt, RapidHashMap};
use regolith::sync::{Notify, OnceCell};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

use defra_core::{Action, ActionExecution, ActionStatus};
use storage::corekv::{IterOptions, Key, OnCommit};
use storage::keys::systemstore::{
    ActionProgressKey, ActionReasonKey, ActionStatusKey, CollectionKey,
};

use crate::error::{Error, Result};

mod view_outcome;
mod view_recovery;
pub(crate) use view_outcome::ViewActionOutcome;
pub(crate) use view_recovery::{view_outcome_drive, ViewCleanupCheckpoint};

/// The wait a collection action takes after committing its start record.
pub type ActionStartWait<'gate> =
    std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'gate>>;

/// An embedder hook at the committed start of a collection-wide action.
pub trait ActionStartGate: Send + Sync {
    fn enter<'gate>(
        &'gate self,
        collection_id: &'gate str,
        action: Action,
    ) -> ActionStartWait<'gate>;
}

pub fn encode_status(status: ActionStatus) -> Vec<u8> {
    let mut value = status.value();
    let mut encoded = Vec::with_capacity(3);
    while value >= 0x80 {
        encoded.push(value as u8 | 0x80);
        value >>= 7;
    }
    encoded.push(value as u8);
    encoded
}

pub fn decode_status(bytes: &[u8]) -> Option<ActionStatus> {
    let mut value = 0u32;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if index >= 3 {
            return None;
        }
        value |= u32::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            if index + 1 != bytes.len() {
                return None;
            }
            return u16::try_from(value).ok().map(ActionStatus::new);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActionKey {
    collection_id: Arc<str>,
    action: Action,
    subject: String,
    // A replacement can start its own refresh before a retired one returns.
    refresh: Option<RefreshOwner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RefreshOwner {
    root: u32,
    generation: u64,
    target: RefreshTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RefreshTarget {
    View(Arc<str>),
    Collection,
}

fn generation_key(id: &str) -> Vec<u8> {
    format!("/a/refresh-generation/{id}").into_bytes()
}

/// The same version can be made active again under the same root. Keep
/// this counter across refresh completion, but not across root deletion.
pub(crate) async fn refresh_generation(
    systemstore: &datastore::NamespaceView,
    id: &str,
) -> Result<u64> {
    let Some(value) = systemstore.get(&generation_key(id)).await? else {
        return Ok(0);
    };
    let bytes = value.as_ref().try_into().map_err(|_| {
        Error::Serialization(format!("invalid refresh generation for collection '{id}'"))
    })?;
    Ok(u64::from_be_bytes(bytes))
}

impl RefreshOwner {
    async fn is_current(&self, systemstore: &datastore::NamespaceView, id: &str) -> Result<bool> {
        if crate::collection::load_persisted_collection_short_id(systemstore, id).await?
            != Some(self.root)
        {
            return Ok(false);
        }
        match &self.target {
            RefreshTarget::View(version) => {
                crate::view::ops::owns_refresh(systemstore, self.root, version, self.generation)
                    .await
            }
            RefreshTarget::Collection => {
                Ok(refresh_generation(systemstore, id).await? == self.generation)
            }
        }
    }
}

impl ActionKey {
    /// Process-local delivery dedup follows the action, not the refresh owner
    /// that claimed it: recovery resumes the same action without an owner.
    fn delivery(&self) -> Self {
        Self {
            refresh: None,
            ..self.clone()
        }
    }

    fn execution(&self, status: ActionStatus, reason: &str) -> ActionExecution {
        ActionExecution {
            collection_id: self.collection_id.to_string(),
            action: self.action,
            subject: self.subject.clone(),
            status,
            reason: reason.to_owned(),
            pending: None,
        }
    }
}

pub struct ActionRegistry {
    pub active: HopscotchMap<ActionKey, (), RandomState>,
    finished: Notify,
    view_delivered: HopscotchMap<ActionKey, u64, RandomState>,
    view_resume_after: AtomicU64,
    view_registration_resume_after: AtomicU64,
    /// Set once the view action batches an earlier process left are settled.
    leftover_batches: OnceCell<()>,
}

impl Default for ActionRegistry {
    fn default() -> Self {
        Self {
            active: HopscotchMap::with_hasher(RandomState::default()),
            finished: Notify::new(),
            view_delivered: HopscotchMap::with_hasher(RandomState::default()),
            view_resume_after: AtomicU64::new(0),
            view_registration_resume_after: AtomicU64::new(0),
            leftover_batches: OnceCell::new(),
        }
    }
}

impl ActionRegistry {
    /// True when no process-local action claim is held.
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    fn is_active(&self, key: &ActionKey) -> bool {
        self.active.contains_key(key)
    }
}

/// Owns the process-local claim for one collection-wide action.
///
/// Dropping the lease always releases the claim, including when the operation
/// future is cancelled or persisting its terminal state fails. The status in
/// the system store remains the externally visible lifecycle record and may be
/// overwritten by the next execution after a restart or abandoned operation.
pub struct ActionExecutionLease {
    claim: Arc<ActiveAction>,
    view_batch: Option<u64>,
}

struct ActiveAction {
    registry: Arc<ActionRegistry>,
    key: ActionKey,
}

impl ActiveAction {
    async fn owner_is_current(&self, systemstore: &datastore::NamespaceView) -> Result<bool> {
        if let Some(owner) = &self.key.refresh {
            owner
                .is_current(systemstore, self.key.collection_id.as_ref())
                .await
        } else {
            Ok(true)
        }
    }

    /// Whether this unowned lease (recovery or a staged view) already has a
    /// live owned claim for the same action. Recovery never settles over a
    /// live request's lease, current or retired.
    fn overlaps_live_owner(&self) -> bool {
        self.key.refresh.is_none()
            && self.registry.active.keys().any(|other| {
                other.refresh.is_some()
                    && other.collection_id == self.key.collection_id
                    && other.action == self.key.action
                    && (other.subject == self.key.subject
                        || self.key.action == Action::REFRESH_DATASTORE)
            })
    }

    fn delivered(&self, batch: Option<u64>) -> bool {
        batch.is_some_and(|id| self.registry.view_delivered.get(&self.key.delivery()) == Some(id))
    }

    fn publish_terminal(
        &self,
        batch: Option<u64>,
        bus: &dyn events::Bus,
        execution: ActionExecution,
    ) {
        if self.delivered(batch) {
            return;
        }
        bus.publish(events::Message::action_execution(execution));
        if let Some(id) = batch {
            self.registry.view_delivered.insert(self.key.delivery(), id);
        }
    }
}

impl ActionExecutionLease {
    fn acquire(
        registry: Arc<ActionRegistry>,
        collection_id: &str,
        action: Action,
        subject: &str,
        refresh: Option<RefreshOwner>,
    ) -> Result<Self> {
        let key = ActionKey {
            collection_id: Arc::from(collection_id),
            action,
            subject: subject.to_string(),
            refresh,
        };
        if registry.active.insert_if_absent(key.clone(), ()).is_some() {
            return Err(Error::ActionInProgress {
                collection_id: collection_id.to_string(),
                action: action.value(),
            });
        }
        Ok(Self {
            claim: Arc::new(ActiveAction { registry, key }),
            view_batch: None,
        })
    }

    pub(crate) fn collection_id(&self) -> &str {
        &self.claim.key.collection_id
    }

    pub(crate) fn action(&self) -> Action {
        self.claim.key.action
    }

    pub(crate) fn subject(&self) -> &str {
        &self.claim.key.subject
    }

    /// The refresh generation a view's build registered under.
    pub(crate) fn refresh_generation(&self) -> Option<u64> {
        self.claim
            .key
            .refresh
            .as_ref()
            .map(|owner| owner.generation)
    }

    pub(super) fn forget_view_delivery(&self) {
        if let Some(id) = self.view_batch {
            self.claim
                .registry
                .view_delivered
                .remove_if(&self.claim.key.delivery(), |delivered| *delivered == id);
        }
    }

    /// A refresh prepared for a selected view may only publish rows while it
    /// still owns that view's definition and generation. A lease with no
    /// refresh owner was claimed for a view created in the caller's
    /// transaction and has no committed definition to fence against.
    pub(crate) async fn owns_view_refresh(
        &self,
        systemstore: &datastore::NamespaceView,
        root: u32,
        version_id: &str,
    ) -> Result<bool> {
        match &self.claim.key.refresh {
            Some(RefreshOwner {
                root: owner_root,
                generation,
                target: RefreshTarget::View(owner_version),
            }) if *owner_root == root && owner_version.as_ref() == version_id => {
                crate::view::ops::owns_refresh(systemstore, root, version_id, *generation).await
            }
            Some(_) => Ok(false),
            None => Ok(true),
        }
    }
}

/// Every key an action's record is spread over.
fn action_record_keys(collection_id: &str, action: Action, subject: &str) -> [Vec<u8>; 3] {
    [
        ActionStatusKey::with_subject(collection_id, action, subject).bytes(),
        ActionReasonKey::new(collection_id, action, subject).bytes(),
        ActionProgressKey::new(collection_id, action, subject).bytes(),
    ]
}

async fn delete_keys(systemstore: &datastore::NamespaceView, keys: &[Vec<u8>]) -> Result<()> {
    for key in keys {
        systemstore.delete(key).await.map_err(Error::from)?;
    }
    Ok(())
}

/// Delete every key of an action's record from `systemstore`.
pub(crate) async fn delete_action_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
) -> Result<()> {
    delete_keys(
        systemstore,
        &action_record_keys(collection_id, action, subject),
    )
    .await
}

/// A retired lease cannot settle against another active definition. Remove
/// its record in the transaction that hands the view to its successor.
pub(crate) async fn retire_view_refresh(
    systemstore: &datastore::NamespaceView,
    previous: &schema::CollectionVersion,
) -> Result<()> {
    if !previous.is_active {
        return Ok(());
    }
    retire_active_refresh(systemstore, &previous.collection_id).await
}

pub(crate) async fn retire_active_refresh(
    systemstore: &datastore::NamespaceView,
    id: &str,
) -> Result<()> {
    // A registration may already hold the generation without a durable
    // start record. Fence it even if the same version is reactivated.
    let next = refresh_generation(systemstore, id)
        .await?
        .checked_add(1)
        .ok_or_else(|| Error::Other(format!("refresh generation exhausted for '{id}'")))?;
    systemstore
        .set(&generation_key(id), &next.to_be_bytes())
        .await?;
    systemstore.delete(&view_recovery::owner_key(id)).await?;
    delete_refresh_records(systemstore, id).await
}

pub(crate) async fn retire_root_refresh(
    systemstore: &datastore::NamespaceView,
    id: &str,
) -> Result<()> {
    systemstore.delete(&generation_key(id)).await?;
    systemstore.delete(&view_recovery::owner_key(id)).await?;
    delete_refresh_records(systemstore, id).await
}

/// Delete every refresh record of `collection_id`, whichever definition its
/// `Subject` names: a view lists at most one build
/// (`defra.view.status.build_action`).
pub(crate) async fn delete_refresh_records(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<()> {
    for (subject, _) in refresh_records(systemstore, collection_id).await? {
        delete_action_record(
            systemstore,
            collection_id,
            Action::REFRESH_DATASTORE,
            &subject,
        )
        .await?;
    }
    Ok(())
}

/// Every refresh record of `collection_id`: its subject and status.
async fn refresh_records(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<Vec<(String, Option<ActionStatus>)>> {
    // The empty subject's key ends at the action, outside the subject prefix.
    let unnamed = ActionStatusKey::with_subject(collection_id, Action::REFRESH_DATASTORE, "");
    let mut records = Vec::new();
    if let Some(value) = systemstore
        .get(&unnamed.bytes())
        .await
        .map_err(Error::from)?
    {
        records.push((String::new(), decode_status(&value)));
    }
    let mut iter = systemstore
        .iterator(
            IterOptions::new().with_prefix(ActionStatusKey::action_prefix(
                collection_id,
                Action::REFRESH_DATASTORE,
            )),
        )
        .await
        .map_err(Error::from)?;
    let pairs = iter.collect_all().await.map_err(Error::Storage)?;
    iter.close().await.map_err(Error::Storage)?;
    records.extend(pairs.into_iter().filter_map(|pair| {
        let key = ActionStatusKey::parse(&pair.key)?;
        (key.action == Action::REFRESH_DATASTORE).then(|| (key.subject, decode_status(&pair.value)))
    }));
    Ok(records)
}

/// The running or failed build of the view `view` as the view listing's
/// `Execution` shows it (`defra.view.status.listing`), with its `Reason`
/// and `Pending`; with none, a completed action whose `Subject` is the
/// view's active definition. A view lists at most one build
/// (`defra.view.status.build_action`).
pub(crate) async fn view_build_execution(
    systemstore: &datastore::NamespaceView,
    view: &schema::CollectionVersion,
) -> Result<ActionExecution> {
    let listed = refresh_records(systemstore, &view.collection_id)
        .await?
        .into_iter()
        .find_map(|(subject, status)| {
            status
                .filter(|status| *status != ActionStatus::COMPLETED)
                .map(|status| (subject, status))
        });
    let Some((subject, status)) = listed else {
        return Ok(ActionExecution {
            collection_id: view.collection_id.clone(),
            action: Action::REFRESH_DATASTORE,
            subject: view.version_id.clone(),
            status: ActionStatus::COMPLETED,
            ..Default::default()
        });
    };
    let key =
        ActionStatusKey::with_subject(&view.collection_id, Action::REFRESH_DATASTORE, subject);
    Ok(ActionExecution {
        reason: action_reason(systemstore, &key).await?,
        pending: switch_pending(systemstore, &key).await?,
        collection_id: key.collection_id,
        action: key.action,
        subject: key.subject,
        status,
    })
}

/// Write the build record of `view` in the transaction that asks for its
/// build: an `AddView` adding it, or an explicit transaction's
/// `RefreshViews`. The build that runs after the commit takes the record
/// over (`defra.view.atomic_materialization.actions`).
pub(crate) async fn stage_view_build_record(
    systemstore: &datastore::NamespaceView,
    view: &schema::CollectionVersion,
) -> Result<()> {
    view_recovery::check_view_action_available(systemstore, &view.collection_id).await?;
    delete_refresh_records(systemstore, &view.collection_id).await?;
    stage_action_start(
        systemstore,
        &view.collection_id,
        Action::REFRESH_DATASTORE,
        &view.version_id,
    )
    .await
}

/// Drop the running record of a view whose build was asked for but has
/// nothing to build any more (it is no longer active and stored). A failed
/// build's record stays, and so does one a recovery batch owns.
pub(crate) async fn drop_unbuilt_refresh_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<()> {
    if view_recovery::check_view_action_available(systemstore, collection_id)
        .await
        .is_err()
    {
        return Ok(());
    }
    for (subject, status) in refresh_records(systemstore, collection_id).await? {
        if status == Some(ActionStatus::IN_PROGRESS) {
            delete_action_record(
                systemstore,
                collection_id,
                Action::REFRESH_DATASTORE,
                &subject,
            )
            .await?;
        }
    }
    Ok(())
}

/// Mark errored, with `reason`, the build record a committed `AddView` or
/// explicit `RefreshViews` left `IN_PROGRESS` for a build whose registration
/// then failed (`defra.view.status.build_action`). The record is the
/// operation's own: it names a definition, and no recovery batch owns the
/// view. A record a batch owns stays for the batch to settle.
pub(crate) async fn fail_unregistered_build_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    reason: &str,
) -> Result<()> {
    if view_recovery::check_view_action_available(systemstore, collection_id)
        .await
        .is_err()
    {
        return Ok(());
    }
    for (subject, status) in refresh_records(systemstore, collection_id).await? {
        if subject.is_empty()
            || status != Some(ActionStatus::IN_PROGRESS)
            || is_switch_record(systemstore, collection_id, &subject).await?
        {
            continue;
        }
        stage_action_failure(
            systemstore,
            collection_id,
            Action::REFRESH_DATASTORE,
            &subject,
            reason,
        )
        .await?;
        let progress = ActionProgressKey::new(collection_id, Action::REFRESH_DATASTORE, &subject);
        systemstore.delete(&progress.bytes()).await?;
    }
    Ok(())
}

/// Whether `collection_id` has a build record that names a definition, that no
/// recovery batch owns and that is `IN_PROGRESS` or was interrupted by a stop:
/// a committed build no process started or ended, owed again at a restart
/// (`defra.view.atomic_materialization.restart`).
pub(crate) async fn has_unstarted_build_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<bool> {
    if view_recovery::check_view_action_available(systemstore, collection_id)
        .await
        .is_err()
    {
        return Ok(false);
    }
    // A view-only peer's switch has such a record too: the caller leaves a
    // running switch out first (`DB::resumes_switch`).
    for (subject, status) in refresh_records(systemstore, collection_id).await? {
        if subject.is_empty() {
            continue;
        }
        if status == Some(ActionStatus::IN_PROGRESS)
            || status == Some(ActionStatus::ERRORED)
                && view_recovery::was_interrupted(systemstore, collection_id, &subject).await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the refresh record of `collection_id` for `subject` is a view-only
/// peer's switch, which carries its `Pending` count where a rebuild's record
/// carries none (`defra.view.sync.view_only.switch_status`). A switch's
/// record is its switch's to settle.
pub(crate) async fn is_switch_record(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    subject: &str,
) -> Result<bool> {
    let progress = ActionProgressKey::new(collection_id, Action::REFRESH_DATASTORE, subject);
    Ok(systemstore.get(&progress.bytes()).await?.is_some())
}

/// Start the durable action in the transaction that defines its work.
pub(crate) async fn stage_action_start(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
) -> Result<()> {
    let [status, reason, progress] = action_record_keys(collection_id, action, subject);
    systemstore
        .set(&status, &encode_status(ActionStatus::IN_PROGRESS))
        .await?;
    delete_keys(systemstore, &[reason, progress]).await
}

/// Mark an action's record errored with `reason`, keeping its progress.
pub(crate) async fn stage_action_failure(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
    action: Action,
    subject: &str,
    reason: &str,
) -> Result<()> {
    let [status_key, reason_key, _] = action_record_keys(collection_id, action, subject);
    systemstore
        .set(&status_key, &encode_status(ActionStatus::ERRORED))
        .await
        .map_err(Error::from)?;
    systemstore
        .set(&reason_key, reason.as_bytes())
        .await
        .map_err(Error::from)
}

enum ActionChange {
    Start,
    Fail(String),
    Complete,
}

struct WriteAction {
    key: ActionKey,
    change: ActionChange,
    bus: Option<Arc<dyn events::Bus>>,
}

impl super::BasicWrite for WriteAction {
    async fn run(&mut self, txn: &datastore::BasicTxn) -> Result<()> {
        let systemstore = txn.systemstore();
        let id = self.key.collection_id.as_ref();
        let action = self.key.action;
        let subject = &self.key.subject;
        if let Some(owner) = &self.key.refresh {
            if !owner.is_current(&systemstore, id).await? {
                // Never publish an event or mutate the replacement's record.
                if matches!(self.change, ActionChange::Start) {
                    return Err(match &owner.target {
                        RefreshTarget::View(version) => {
                            Error::CollectionVersionNotFound(version.to_string())
                        }
                        RefreshTarget::Collection => Error::CollectionNotFound(id.to_owned()),
                    });
                }
                return Ok(());
            }
        }
        let (status, reason) = match &self.change {
            ActionChange::Start => {
                if action == Action::REFRESH_DATASTORE && subject.is_empty() {
                    view_recovery::check_view_action_available(&systemstore, id).await?;
                }
                stage_action_start(&systemstore, id, action, subject).await?;
                (ActionStatus::IN_PROGRESS, "")
            }
            ActionChange::Fail(reason) => {
                stage_action_failure(&systemstore, id, action, subject, reason).await?;
                let progress = ActionProgressKey::new(id, action, subject).bytes();
                systemstore.delete(&progress).await?;
                (ActionStatus::ERRORED, reason.as_str())
            }
            ActionChange::Complete => {
                delete_action_record(&systemstore, id, action, subject).await?;
                (ActionStatus::COMPLETED, "")
            }
        };
        if let Some(bus) = &self.bus {
            let bus = Arc::clone(bus);
            let execution = self.key.execution(status, reason);
            systemstore
                .on_commit(OnCommit::OrderedAndWait(Box::new(move || {
                    bus.publish(events::Message::action_execution(execution));
                })))
                .await?;
        }
        Ok(())
    }
}

impl Drop for ActiveAction {
    fn drop(&mut self) {
        self.registry.active.remove(&self.key);
        self.registry.finished.notify_waiters();
    }
}

impl crate::database::DB {
    /// Wait until no process-local lease holds `action` for `subject`, or
    /// the database starts to close.
    #[cfg(all(not(target_arch = "wasm32"), feature = "car-backup"))]
    pub(crate) async fn wait_for_action(&self, collection_id: &str, action: Action, subject: &str) {
        let key = ActionKey {
            collection_id: collection_id.to_string().into(),
            action,
            subject: subject.to_string(),
            refresh: None,
        };
        loop {
            let finished = self.active_actions.finished.notified();
            if !self.active_actions.is_active(&key) || self.is_closed() {
                return;
            }
            let closing = self.closing();
            let _ =
                futures::future::select(std::pin::pin!(finished), std::pin::pin!(closing)).await;
        }
    }

    pub async fn register_action(
        &self,
        collection_id: &str,
        action: Action,
    ) -> Result<ActionExecutionLease> {
        self.register_action_with_subject(collection_id, action, "")
            .await
    }

    pub async fn register_action_with_subject(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        let lease = if action == Action::REFRESH_DATASTORE {
            let txn = self.new_txn(true).await?;
            let systemstore = txn.systemstore()?;
            let lease = self
                .claim_refresh(&systemstore, collection_id, subject)
                .await?;
            drop(systemstore);
            txn.discard()?;
            lease
        } else {
            self.resume_action(collection_id, action, subject)?
        };
        self.write_action(&lease, ActionChange::Start).await?;
        self.enter_action_gate(&lease).await;
        Ok(lease)
    }

    /// An in-place query patch keeps the version ID. Only take the generation
    /// from a snapshot that still holds the definition selected for the query.
    async fn selected_view_generation(
        &self,
        systemstore: &datastore::NamespaceView,
        view: &schema::CollectionVersion,
    ) -> Result<u64> {
        let missing = || Error::CollectionVersionNotFound(view.version_id.clone());
        if !crate::view::ops::registered_view(systemstore, view).await? {
            return Err(missing());
        }
        let root =
            crate::collection::load_persisted_collection_short_id(systemstore, &view.collection_id)
                .await?
                .ok_or_else(missing)?;
        let definition = systemstore
            .get(&CollectionKey::new(&view.version_id).bytes())
            .await?
            .ok_or_else(missing)?;

        // Reuse a decoded definition only for the exact stored bytes and root.
        let exact = self.collections.peek(|cache| {
            cache.by_version(&view.version_id).is_some_and(|known| {
                crate::collection::loader::exact_schema_wire_matches(
                    known,
                    &view.version_id,
                    &definition,
                    Some(root),
                ) && known.schema() == view
            })
        });
        if !exact {
            let mut stored: schema::CollectionVersion = serde_json::from_slice(&definition)
                .map_err(|error| {
                    Error::collection_schema_json(
                        format!(
                            "failed to deserialize collection version '{}'",
                            view.version_id
                        ),
                        error,
                    )
                })?;
            stored.root_id = root;
            if &stored != view {
                return Err(missing());
            }
        }
        refresh_generation(systemstore, &view.collection_id).await
    }

    /// Claim both the root and the active version selected before registration.
    #[cfg(test)]
    pub(crate) async fn register_view_refresh(
        &self,
        view: &schema::CollectionVersion,
    ) -> Result<ActionExecutionLease> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let generation = self.selected_view_generation(&systemstore, view).await?;
        drop(systemstore);
        txn.discard()?;
        let lease = ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            &view.collection_id,
            Action::REFRESH_DATASTORE,
            "",
            Some(RefreshOwner {
                root: view.root_id,
                generation,
                target: RefreshTarget::View(Arc::from(view.version_id.as_str())),
            }),
        )?;
        self.write_action(&lease, ActionChange::Start).await?;
        self.enter_action_gate(&lease).await;
        Ok(lease)
    }

    async fn enter_action_gate(&self, lease: &ActionExecutionLease) {
        if let Some(gate) = &self.options().action_start_gate {
            gate.enter(lease.collection_id(), lease.action()).await;
        }
    }

    /// Stage a refresh for a selected, committed view in the caller's
    /// transaction. The lease carries the view's root and generation, so a
    /// later patch retires or fences this start.
    pub(crate) async fn stage_view_refresh(
        &self,
        systemstore: &datastore::NamespaceView,
        view: &schema::CollectionVersion,
    ) -> Result<ActionExecutionLease> {
        let generation = self.selected_view_generation(systemstore, view).await?;
        view_recovery::check_view_action_available(systemstore, &view.collection_id).await?;
        self.check_no_collection_refresh(systemstore, view).await?;
        let lease = ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            &view.collection_id,
            Action::REFRESH_DATASTORE,
            &view.version_id,
            Some(RefreshOwner {
                root: view.root_id,
                generation,
                target: RefreshTarget::View(Arc::from(view.version_id.as_str())),
            }),
        )?;
        delete_refresh_records(systemstore, &view.collection_id).await?;
        stage_action_start(
            systemstore,
            &view.collection_id,
            Action::REFRESH_DATASTORE,
            &view.version_id,
        )
        .await?;
        Ok(lease)
    }

    /// A refresh claimed through `register_action` names no definition and
    /// holds the whole collection, so a view build waits for it while its
    /// owner is current. A stale claim, retired by a patch or a delete, does
    /// not block the build.
    async fn check_no_collection_refresh(
        &self,
        systemstore: &datastore::NamespaceView,
        view: &schema::CollectionVersion,
    ) -> Result<()> {
        let claims: Vec<ActionKey> = self
            .active_actions
            .active
            .keys()
            .filter(|other| {
                other.collection_id.as_ref() == view.collection_id
                    && other.action == Action::REFRESH_DATASTORE
                    && other.subject.is_empty()
            })
            .collect();
        for claim in claims {
            let current = match &claim.refresh {
                Some(owner) => owner.is_current(systemstore, &view.collection_id).await?,
                None => true,
            };
            if current {
                return Err(Error::ActionInProgress {
                    collection_id: view.collection_id.clone(),
                    action: Action::REFRESH_DATASTORE.value(),
                });
            }
        }
        Ok(())
    }

    /// Register and commit an unowned refresh action for a view created in an
    /// explicit transaction, whose definition is not committed yet.
    pub async fn register_staged_view_action(
        &self,
        collection_id: &str,
        action: Action,
    ) -> Result<ActionExecutionLease> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        let lease = self
            .stage_view_action(&systemstore, collection_id, action, "")
            .await?;
        drop(systemstore);
        txn.commit().await?;
        self.publish_started_action(&lease);
        self.enter_action_gate(&lease).await;
        Ok(lease)
    }

    pub async fn stage_action(
        &self,
        systemstore: &datastore::NamespaceView,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        let lease = if action == Action::REFRESH_DATASTORE {
            self.claim_refresh(systemstore, collection_id, subject)
                .await?
        } else {
            self.resume_action(collection_id, action, subject)?
        };
        if action == Action::REFRESH_DATASTORE && subject.is_empty() {
            view_recovery::check_view_action_available(systemstore, collection_id).await?;
        }
        stage_action_start(systemstore, collection_id, action, subject).await?;
        Ok(lease)
    }

    /// Claim an action for a view whose definition is not committed yet, such
    /// as one staged by the transaction that is adding it. There is no
    /// committed root or generation to fence against, so the lease carries no
    /// refresh owner and only the local claim and durable owner key guard it.
    pub async fn stage_view_action(
        &self,
        systemstore: &datastore::NamespaceView,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        let lease = self.resume_action(collection_id, action, subject)?;
        if action == Action::REFRESH_DATASTORE && subject.is_empty() {
            view_recovery::check_view_action_available(systemstore, collection_id).await?;
        }
        stage_action_start(systemstore, collection_id, action, subject).await?;
        Ok(lease)
    }

    async fn claim_refresh(
        &self,
        systemstore: &datastore::NamespaceView,
        collection_id: &str,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        if !subject.is_empty() {
            return Err(Error::Other("a datastore refresh has no subject".into()));
        }
        // A public registration needs a persisted root to fence against. The
        // unowned leases staged views and recovery batches carry are claimed by
        // `stage_view_action` and `resume_action`, never through this path.
        let root =
            crate::collection::require_persisted_collection_short_id(systemstore, collection_id)
                .await?;
        // The cache supplies only a spelling. Resolve it against this transaction,
        // never by choosing the first active flag in the version history.
        let hint = self
            .collections
            .peek(|cache| cache.by_id(collection_id).map(|c| c.name().to_owned()));
        let mut current = match hint {
            Some(name) => crate::txn::load_collection_definition(systemstore, &name)
                .await?
                .filter(|v| v.collection_id == collection_id && v.is_active),
            None => None,
        };
        if current.is_none() {
            if let Some(name) =
                crate::collection::ops::registered_name_for_collection(systemstore, collection_id)
                    .await?
            {
                current = crate::txn::load_collection_definition(systemstore, &name).await?;
            }
        }
        let target = current
            .filter(|v| v.is_active && crate::is_refreshable_view(v))
            .map_or(RefreshTarget::Collection, |v| {
                RefreshTarget::View(Arc::from(v.version_id))
            });
        ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            collection_id,
            Action::REFRESH_DATASTORE,
            subject,
            Some(RefreshOwner {
                root,
                generation: refresh_generation(systemstore, collection_id).await?,
                target,
            }),
        )
    }

    /// Whether some live process claim already owns `collection_id`'s action,
    /// whatever refresh owner it carries. Recovery may take a batch only when
    /// no request lease, current or retired, is still live.
    pub(crate) fn action_claim_is_busy(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> bool {
        // A view's build names its definition as its subject, and a view runs
        // one build at a time, so any refresh claim of the view is busy.
        self.active_actions.active.keys().any(|other| {
            other.collection_id.as_ref() == collection_id
                && other.action == action
                && (other.subject == subject || action == Action::REFRESH_DATASTORE)
        })
    }

    /// Claim a committed action for this process, leaving its durable record as is.
    pub(crate) fn resume_action(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<ActionExecutionLease> {
        ActionExecutionLease::acquire(
            Arc::clone(&self.active_actions),
            collection_id,
            action,
            subject,
            None,
        )
    }

    pub fn publish_started_action(&self, lease: &ActionExecutionLease) {
        if lease.action() == Action::REFRESH_DATASTORE && !lease.collection_id().is_empty() {
            // A committed start has already checked that the prior batch no longer owns this key.
            lease
                .claim
                .registry
                .view_delivered
                .remove_if(&lease.claim.key.delivery(), |prior| {
                    Some(*prior) != lease.view_batch
                });
        }
        self.publish_action(lease, ActionStatus::IN_PROGRESS, "");
    }

    /// Whether any action of `leases` still has its durable record. A commit
    /// that completed the action deleted every key of each record in the same
    /// transaction as the work it describes.
    pub(crate) async fn any_action_record_exists(
        &self,
        leases: &[ActionExecutionLease],
    ) -> Result<bool> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        for lease in leases {
            let key = ActionStatusKey::with_subject(
                lease.collection_id(),
                lease.action(),
                lease.subject(),
            );
            if systemstore
                .get(&key.bytes())
                .await
                .map_err(Error::from)?
                .is_some()
            {
                drop(systemstore);
                txn.discard()?;
                return Ok(true);
            }
        }
        drop(systemstore);
        txn.discard()?;
        Ok(false)
    }

    pub(crate) fn publish_failed_action(&self, lease: &ActionExecutionLease, reason: &str) {
        self.publish_action(lease, ActionStatus::ERRORED, reason);
    }

    async fn write_action(&self, lease: &ActionExecutionLease, change: ActionChange) -> Result<()> {
        self.transact_basic(WriteAction {
            key: lease.claim.key.clone(),
            change,
            bus: self.event_bus().cloned(),
        })
        .await
    }

    pub async fn fail_action(&self, lease: ActionExecutionLease, reason: &str) -> Result<()> {
        self.write_action(&lease, ActionChange::Fail(reason.to_owned()))
            .await
    }

    pub async fn complete_action(&self, lease: ActionExecutionLease) -> Result<()> {
        self.write_action(&lease, ActionChange::Complete).await
    }

    pub(crate) async fn stage_action_completion(
        &self,
        systemstore: &datastore::NamespaceView,
        lease: &ActionExecutionLease,
    ) -> Result<()> {
        delete_keys(
            systemstore,
            &action_record_keys(lease.collection_id(), lease.action(), lease.subject()),
        )
        .await
    }

    /// Announce that the action of `lease` completed, once the commit that
    /// cleared its record has landed.
    pub(crate) fn publish_completed_action(&self, lease: &ActionExecutionLease) {
        let Some(bus) = self.event_bus() else {
            return;
        };
        lease.claim.publish_terminal(
            lease.view_batch,
            bus.as_ref(),
            ActionExecution {
                collection_id: lease.collection_id().to_string(),
                action: lease.action(),
                subject: lease.subject().to_string(),
                status: ActionStatus::COMPLETED,
                ..Default::default()
            },
        );
    }

    pub async fn clear_action(
        &self,
        collection_id: &str,
        action: Action,
        subject: &str,
    ) -> Result<()> {
        let txn = self.new_txn(false).await?;
        let systemstore = txn.systemstore()?;
        if action == Action::REFRESH_DATASTORE && subject.is_empty() {
            view_recovery::check_view_action_available(&systemstore, collection_id).await?;
        }
        delete_keys(
            &systemstore,
            &action_record_keys(collection_id, action, subject),
        )
        .await?;
        drop(systemstore);
        txn.commit().await
    }

    /// [`Self::list_actions_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn list_actions(&self) -> Result<Vec<ActionExecution>> {
        self.list_actions_as(&defra_core::RequestContext::ambient())
            .await
    }

    /// List actions that are in progress or ended with an error.
    pub async fn list_actions_as(
        &self,
        context: &defra_core::RequestContext,
    ) -> Result<Vec<ActionExecution>> {
        self.check_node_access_as(context, acp::nac::NodePermission::ActionList)
            .await?;

        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let executions = action_executions(&systemstore).await?;
        drop(systemstore);
        txn.discard()?;
        Ok(executions)
    }

    /// [`Self::list_index_actions_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn list_index_actions(
        &self,
        collection_id: &str,
    ) -> Result<RapidHashMap<u32, ActionExecution>> {
        self.list_index_actions_as(&defra_core::RequestContext::ambient(), collection_id)
            .await
    }

    pub async fn list_index_actions_as(
        &self,
        context: &defra_core::RequestContext,
        collection_id: &str,
    ) -> Result<RapidHashMap<u32, ActionExecution>> {
        self.check_collection_or_node_access_as(
            context,
            (!collection_id.is_empty()).then_some(collection_id),
            acp::nac::NodePermission::IndexList,
        )
        .await?;

        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let executions = index_listing_executions(&systemstore, collection_id).await?;
        drop(systemstore);
        txn.discard()?;
        Ok(executions)
    }

    fn publish_action(&self, lease: &ActionExecutionLease, status: ActionStatus, reason: &str) {
        if let Some(bus) = self.event_bus() {
            bus.publish(events::Message::action_execution(
                lease.claim.key.execution(status, reason),
            ));
        }
    }
}

/// Every action record in the store, in progress or ended with an error.
pub(crate) async fn action_executions(
    systemstore: &datastore::NamespaceView,
) -> Result<Vec<ActionExecution>> {
    let mut iter = systemstore
        .iterator(IterOptions::new().with_prefix(ActionStatusKey::prefix()))
        .await
        .map_err(Error::from)?;
    let pairs = iter.collect_all().await.map_err(Error::Storage)?;
    iter.close().await.map_err(Error::Storage)?;

    let mut executions = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let key = ActionStatusKey::parse(&pair.key).ok_or_else(|| {
            Error::Serialization(format!(
                "invalid action status key: {}",
                String::from_utf8_lossy(&pair.key)
            ))
        })?;
        let status = decode_status(&pair.value).ok_or_else(|| {
            Error::Serialization(format!(
                "invalid action status for collection '{}'",
                key.collection_id
            ))
        })?;
        let reason = action_reason(systemstore, &key).await?;
        let pending = switch_pending(systemstore, &key).await?;
        executions.push(ActionExecution {
            collection_id: key.collection_id,
            action: key.action,
            subject: key.subject,
            status,
            reason,
            pending,
        });
    }
    Ok(executions)
}

/// The `Pending` of a view-only peer's switch, which its build action's
/// progress holds (`defra.view.sync.view_only.switch_status`); none for a
/// rebuild or any other action. Shown, never decided on: read unvalidated.
async fn switch_pending(
    systemstore: &datastore::NamespaceView,
    key: &ActionStatusKey,
) -> Result<Option<u64>> {
    if key.action != Action::REFRESH_DATASTORE {
        return Ok(None);
    }
    let progress = ActionProgressKey::new(&key.collection_id, key.action, &key.subject).bytes();
    Ok(systemstore
        .get_parts(&progress, &[])
        .await
        .map_err(Error::from)?
        .and_then(|value| views::switch_status::decode_pending(&value)))
}

/// The reason recorded on the action `key` names, or empty. It is shown and
/// never decided on, so it is read unvalidated: an action that records a
/// reason while a transaction lists it does not abort that transaction.
async fn action_reason(
    systemstore: &datastore::NamespaceView,
    key: &ActionStatusKey,
) -> Result<String> {
    let reason_key = ActionReasonKey::new(&key.collection_id, key.action, &key.subject).bytes();
    Ok(systemstore
        .get_parts(&reason_key, &[])
        .await
        .map_err(Error::from)?
        .map(|value| String::from_utf8_lossy(&value).into_owned())
        .unwrap_or_default())
}

pub(crate) async fn index_action_statuses(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionStatus>> {
    Ok(index_action_executions(systemstore, collection_id)
        .await?
        .into_iter()
        .map(|(index_id, execution)| (index_id, execution.status))
        .collect())
}

/// [`index_action_executions`] as an index listing shows them: a unique
/// index the owed reindex could not fill, because a migration gave two
/// documents one of its values, lists as a failed build with the reason.
pub(crate) async fn index_listing_executions(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    let mut executions = index_action_executions(systemstore, collection_id).await?;
    if let Some((index_id, reason)) =
        crate::definition::migration::owed_failure(systemstore, collection_id).await?
    {
        executions
            .entry(index_id)
            .or_insert_with(|| ActionExecution {
                collection_id: collection_id.to_string(),
                action: Action::BACKFILL_INDEX,
                subject: index_id.to_string(),
                status: ActionStatus::ERRORED,
                reason,
                pending: None,
            });
    }
    Ok(executions)
}

pub(crate) async fn index_action_executions(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    index_action_records(systemstore, collection_id).await
}

async fn index_action_records(
    systemstore: &datastore::NamespaceView,
    collection_id: &str,
) -> Result<RapidHashMap<u32, ActionExecution>> {
    let mut iter = systemstore
        .iterator(
            IterOptions::new().with_prefix(ActionStatusKey::action_prefix(
                collection_id,
                Action::BACKFILL_INDEX,
            )),
        )
        .await
        .map_err(Error::from)?;
    let pairs = iter.collect_all().await.map_err(Error::Storage)?;
    iter.close().await.map_err(Error::Storage)?;

    let mut executions = RapidHashMap::new();
    for pair in pairs {
        let Some(key) = ActionStatusKey::parse(&pair.key) else {
            continue;
        };
        if key.action != Action::BACKFILL_INDEX {
            continue;
        }
        let Some(status) = decode_status(&pair.value) else {
            continue;
        };
        let Ok(index_id) = key.subject.parse() else {
            continue;
        };
        let reason = action_reason(systemstore, &key).await?;
        executions.insert(
            index_id,
            ActionExecution {
                collection_id: key.collection_id,
                action: key.action,
                subject: key.subject,
                status,
                reason,
                pending: None,
            },
        );
    }
    Ok(executions)
}
