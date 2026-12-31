//! Which views sync on this node, decided from its own definitions on one
//! snapshot (`defra.view.sync.eligibility`): the check every add to the P2P
//! or a replicator's collections, every `SyncDocuments` of a view and the
//! listing's `Sync` read, and the look after each definition change that logs
//! a view becoming ineligible once.

use rapidhash::RapidHashMap;
use schema::{CollectionVersion, ViewStorage};
use views::eligibility::{
    definition_refusal, generation_refusal, storage_refusal, view_sync_eligibility, SyncCauses,
    SyncRefusal, SyncStatus,
};

use crate::collection::ops::registered_collection_names;
use crate::error::Result;
use crate::txn::DbTxn;

impl crate::database::DB {
    /// Why the view `collection`, a name or a collection ID, does not sync on
    /// this node; `None` when it syncs, or when `collection` is not an active
    /// view here.
    pub async fn view_sync_refusal(&self, collection: &str) -> Result<Option<SyncRefusal>> {
        let txn = self.new_txn(true).await?;
        let refusal = self.view_sync_refusal_in(&txn, collection).await;
        let _ = txn.discard();
        refusal
    }

    /// The view listing's `Sync` for the view `collection`, a name or a
    /// collection ID (`defra.view.status.listing.fields`); `None` when it
    /// is not an active view here.
    pub async fn view_sync_status(&self, collection: &str) -> Result<Option<SyncStatus>> {
        let txn = self.new_txn(true).await?;
        let status = async {
            let versions = self.get_all_collection_versions_with_txn(&txn).await?;
            let registered = registered_collection_names(&txn.systemstore()?).await?;
            if find_view(&versions, &registered, collection).is_none() {
                return Ok(None);
            }
            let refusal = self.view_sync_refusal_in(&txn, collection).await?;
            Ok(Some(SyncStatus::of(refusal.as_ref())))
        }
        .await;
        let _ = txn.discard();
        status
    }

    pub(super) async fn view_sync_refusal_in(
        &self,
        txn: &DbTxn,
        collection: &str,
    ) -> Result<Option<SyncRefusal>> {
        let versions = self.get_all_collection_versions_with_txn(txn).await?;
        let registered = registered_collection_names(&txn.systemstore()?).await?;
        let Some(view) = find_view(&versions, &registered, collection) else {
            return Ok(None);
        };
        let held = self.held_collections(txn).await?;
        let truncated = views::generation::read_record(&txn.headstore()?, view.root_id)
            .await?
            .truncated;
        Ok(view_sync_eligibility(view, &held, self.lens_store().as_ref(), truncated).await?)
    }

    /// Why the view `collection`, a name or a collection ID, does not sync
    /// in its generation of the definition `definition` here: the view's own
    /// refusal first, then the scope and source of that generation when it is
    /// live (`defra.view.sync.eligibility.scope_refusal`,
    /// `.view_source_refusal`, `ViewEligibility`'s `GenOk`). What a send, a pull answer and the receive gate go by.
    pub(super) async fn view_generation_refusal_in(
        &self,
        txn: &DbTxn,
        collection: &str,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        if let Some(refusal) = self.view_sync_refusal_in(txn, collection).await? {
            return Ok(Some(refusal));
        }
        let versions = self.get_all_collection_versions_with_txn(txn).await?;
        let registered = registered_collection_names(&txn.systemstore()?).await?;
        let Some(view) = find_view(&versions, &registered, collection) else {
            return Ok(None);
        };
        let held = self.held_collections(txn).await?;
        self.live_generation_refusal_in(txn, &versions, &held, view.root_id, definition)
            .await
    }

    /// Why a pull may take nothing into the generation of the definition
    /// `definition` of the view whose short ID is `view`: a cause the active
    /// definition gives, a source under a policy, a scope that does not sync
    /// yet or a source that is a view, then those of that generation's
    /// definition when it is live. The
    /// view being truncated or `OnDemand` here does not refuse it, so a switch
    /// still pulls one (`defra.view.sync.eligibility.truncated`,
    /// `defra.view.sync.on_demand`); being `Dagless` does, as the output pulled
    /// before is then only served.
    pub(super) async fn view_take_refusal_in(
        &self,
        txn: &DbTxn,
        view: u32,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let versions = self.get_all_collection_versions_with_txn(txn).await?;
        let Some(active) = versions.iter().find(|version| {
            version.is_active && version.query.is_some() && version.root_id == view
        }) else {
            return Ok(None);
        };
        let held = self.held_collections(txn).await?;
        if let Some(refusal) = definition_refusal(active, &held, self.lens_store().as_ref()).await?
        {
            return Ok(Some(refusal));
        }
        if active.view_storage == ViewStorage::Dagless {
            return Ok(storage_refusal(active));
        }
        self.live_generation_refusal_in(txn, &versions, &held, view, definition)
            .await
    }

    /// The refusal the definition itself gives of the generation of `definition`, when a live
    /// generation of the view `view`, the served one or the one being built,
    /// names it; `None` otherwise, so a definition no live generation names
    /// is refused as not served, after the view's own eligibility.
    async fn live_generation_refusal_in(
        &self,
        txn: &DbTxn,
        versions: &[CollectionVersion],
        held: &[CollectionVersion],
        view: u32,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let record = views::generation::read_record(&txn.headstore()?, view).await?;
        let live = [record.serving.as_ref(), record.building.as_ref()]
            .into_iter()
            .flatten()
            .any(|generation| generation.version_id == definition);
        let version = versions
            .iter()
            .find(|version| version.version_id == definition && version.query.is_some());
        let Some(version) = version.filter(|_| live) else {
            return Ok(None);
        };
        Ok(generation_refusal(version, held, self.lens_store().as_ref()).await?)
    }

    /// Looks at every active view's eligibility by its definitions after a
    /// definition change committed, and logs once each view the change made
    /// ineligible (`defra.view.sync.eligibility.becomes_ineligible`). The
    /// first look, at open, logs nothing. The running switches of a view-only
    /// peer look again too, to list a new refusal or to pull again
    /// (`defra.view.sync.view_only.switch_status`,
    /// `proofs/tla/ViewSwitchRefusal.tla`).
    pub(crate) async fn observe_view_sync(&self) {
        self.recheck_view_switches();
        match self.view_sync_causes().await {
            Ok(causes) => {
                self.view_sync_watch.observe(causes);
            }
            Err(error) => tracing::warn!(%error, "could not read which views sync"),
        }
    }

    async fn view_sync_causes(&self) -> Result<SyncCauses> {
        let txn = self.new_txn(true).await?;
        let causes = async {
            let held = self.held_collections(&txn).await?;
            let mut causes = Vec::new();
            for view in held.iter().filter(|version| version.query.is_some()) {
                let refusal = definition_refusal(view, &held, self.lens_store().as_ref()).await?;
                causes.push((view.collection_id.clone(), refusal));
            }
            Ok(causes)
        }
        .await;
        let _ = txn.discard();
        causes
    }
}

/// The active view `collection` names: by the name it is registered under,
/// which can differ from its definition's, or by collection ID.
fn find_view<'versions>(
    versions: &'versions [CollectionVersion],
    registered: &RapidHashMap<String, String>,
    collection: &str,
) -> Option<&'versions CollectionVersion> {
    let named = registered.get(collection).and_then(|version_id| {
        versions
            .iter()
            .find(|version| version.version_id == *version_id)
    });
    let collection_id = named.map_or(collection, |version| version.collection_id.as_str());
    versions.iter().find(|version| {
        version.is_active && version.query.is_some() && version.collection_id == collection_id
    })
}
