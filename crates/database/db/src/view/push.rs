//! The database's side of view pushes (`defra.view.sync.push`,
//! `proofs/tla/ViewPush.tla`): the versions a build wrote, handed to the
//! network edge once the build completes and only while the view is eligible
//! here, and the receive gate's verdict on a version a peer pushed. The
//! messages, the replicators and the topic stay at the network edge.

use std::sync::Arc;

use cid::Cid;
use schema::CollectionVersion;
use views::role::{view_role, ViewRole};
use views::sync::{check_pushed, Arrival, PushedBlocks, PushedVersion, Verdict, WrittenVersion};

use crate::database::DB;
use crate::error::{Error, Result};

/// The versions of one view a completed build wrote.
#[derive(Clone, Debug)]
pub struct WrittenVersions {
    /// The view's name.
    pub name: String,
    /// The view's collection ID, which peers name it and its topic by.
    pub collection_id: String,
    /// The view CID of the definition the versions are of.
    pub definition: Cid,
    /// Each version, by its blocks' CIDs ([`DB::view_version_blocks`]).
    pub versions: Arc<Vec<WrittenVersion>>,
}

/// What sends the view versions this node writes to its peers: told from
/// the callback of the commit that switches the view to them, so it must not
/// wait or do I/O there; it checks eligibility before sending.
pub trait ViewVersionSender: Send + Sync {
    /// `written` are served now.
    fn versions_written(&self, written: WrittenVersions);
}

/// The receive gate's view of a pushed version.
#[derive(Clone, Debug)]
pub struct PushArrival {
    /// The view's name here, when this node holds it.
    pub name: Option<String>,
    /// What the gate answers.
    pub verdict: Verdict,
    /// The checked version, when the gate takes it.
    pub version: Option<PushedVersion>,
    /// The view's short ID, which its keys are under, when this node holds
    /// it.
    pub view: Option<u32>,
    /// Whether the version's definition is the one a build or switch here
    /// fills, so a switch waiting for it can try again at once.
    pub building: bool,
}

impl DB {
    /// Sets what sends the view versions this node writes.
    pub fn set_view_version_sender(&self, sender: Arc<dyn ViewVersionSender>) {
        self.view_version_sender.store(Some(sender));
    }

    /// Whether anything sends the view versions this node writes.
    pub(super) fn sends_view_versions(&self) -> bool {
        self.view_version_sender.load_clone().is_some()
    }

    /// Hands `versions`, which `view`'s build wrote, to the sender. Called
    /// from the callback of the commit that switches the view to the build:
    /// it only queues, and the sender checks the view is still eligible
    /// before it sends (`DB::view_versions_send`).
    pub(super) fn queue_view_versions(
        &self,
        view: &CollectionVersion,
        versions: Arc<Vec<WrittenVersion>>,
    ) {
        if versions.is_empty() {
            return;
        }
        let Some(sender) = self.view_version_sender.load_clone() else {
            return;
        };
        let Ok(definition) = Cid::try_from(view.version_id.as_str()) else {
            return;
        };
        sender.versions_written(WrittenVersions {
            name: view.name.clone(),
            collection_id: view.collection_id.clone(),
            definition,
            versions,
        });
    }

    /// The blocks of `version`, a version this node wrote, for its push: its
    /// items only up to the one that passes `budget`, as a push past it
    /// carries none. `None` when the version is no longer stored.
    pub async fn view_version_blocks(
        &self,
        version: &WrittenVersion,
        budget: usize,
    ) -> Result<Option<PushedBlocks>> {
        let txn = self.new_txn(true).await?;
        let blocks = async {
            Ok::<_, Error>(views::sync::version_blocks(&txn.blockstore()?, version, budget).await?)
        }
        .await;
        let _ = txn.discard();
        blocks
    }

    /// Whether the versions of the definition `definition` of the view
    /// `collection_id` that committed are sent: only while the view is
    /// eligible for sync here, in the generation of that definition too, by
    /// a snapshot read as they are about to go
    /// (`defra.view.sync.eligibility.ineligible`,
    /// `defra.view.sync.eligibility.scope_refusal`).
    pub async fn view_versions_send(&self, collection_id: &str, definition: &str) -> Result<bool> {
        let txn = self.new_txn(true).await?;
        let refusal = self
            .view_send_refusal_in(&txn, collection_id, definition)
            .await;
        let _ = txn.discard();
        match refusal? {
            None => Ok(true),
            Some(refusal) => {
                tracing::debug!(collection_id, %refusal, "an ineligible view's versions are not pushed");
                Ok(false)
            }
        }
    }

    /// The receive gate's verdict on a version of the definition
    /// `definition` of the view `collection_id` that a peer pushed
    /// (`defra.view.sync.push.refusal`, `.not_served`,
    /// `defra.view.sync.admission.maintained_refusal`), from one snapshot.
    pub async fn view_push_arrival(
        &self,
        collection_id: &str,
        definition: Cid,
        pushed: PushedBlocks,
    ) -> Result<PushArrival> {
        let Some(collection) = self.find_collection_by_id(collection_id)? else {
            return Ok(PushArrival {
                name: None,
                verdict: Arrival::default().verdict(),
                version: None,
                view: None,
                building: false,
            });
        };
        let version = collection.schema().clone();
        if version.query.is_none() {
            return Ok(PushArrival {
                name: None,
                verdict: Arrival::default().verdict(),
                version: None,
                view: None,
                building: false,
            });
        }
        let shape = self.group_shape(&version).await?;
        let definition_id = definition.to_string();
        let txn = self.new_txn(true).await?;
        let read = async {
            let eligible_here = self
                .view_generation_refusal_in(&txn, collection_id, &definition_id)
                .await?
                .is_none();
            let record = views::generation::read_record(&txn.headstore()?, version.root_id).await?;
            let role_now = if record.serving.is_none() && record.building.is_none() {
                view_role(&version, &self.held_collections(&txn).await?)?
            } else {
                ViewRole::Maintains
            };
            Ok::<_, Error>((eligible_here, record, role_now))
        }
        .await;
        let _ = txn.discard();
        let (eligible_here, record, role_now) = read?;
        let building = record
            .building
            .as_ref()
            .is_some_and(|generation| generation.version_id == definition_id);
        let served_or_building = views::sync::taking_generations(&record)
            .any(|generation| generation.version_id == definition_id);
        let checked = check_pushed(pushed, definition, &shape);
        if let Err(error) = &checked {
            tracing::debug!(view = %version.name, %error, "a pushed view version is invalid");
        }
        let verdict = Arrival {
            held: true,
            eligible_here,
            maintained_here: views::sync::maintained_here(&record, role_now),
            served_or_building,
            valid: checked.is_ok(),
        }
        .verdict();
        Ok(PushArrival {
            name: Some(version.name.clone()),
            verdict,
            version: (verdict == Verdict::Take).then(|| checked.ok()).flatten(),
            view: Some(version.root_id),
            building,
        })
    }
}
