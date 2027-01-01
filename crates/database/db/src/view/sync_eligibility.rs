//! Which views sync on this node, decided from its own definitions on one
//! snapshot (`defra.view.sync.eligibility`): the check every add to the P2P
//! or a replicator's collections, every `SyncDocuments` of a view and the
//! listing's `Sync` read, and the look after each definition change that logs
//! a view becoming ineligible once.

use std::sync::Arc;

use rapidhash::{RapidHashMap, RapidHashSet};
use regolith::sync::Atom;
use schema::{CollectionVersion, ViewStorage};
use views::eligibility::{
    built_sources_refusal, definition_refusal, storage_refusal, view_sync_eligibility, SyncCauses,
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
            let catalogue = self.catalogue(&txn).await?;
            let Some(view) = catalogue.view(collection) else {
                return Ok(None);
            };
            let refusal = match self.view_refusal(&txn, &catalogue, view).await? {
                Some(refusal) => Some(refusal),
                None => {
                    served_sources_refusal(&txn, &catalogue, view.root_id, &view.version_id).await?
                }
            };
            Ok(Some(SyncStatus::of(refusal.as_ref())))
        }
        .await;
        let _ = txn.discard();
        status
    }

    async fn view_sync_refusal_in(
        &self,
        txn: &DbTxn,
        collection: &str,
    ) -> Result<Option<SyncRefusal>> {
        let catalogue = self.catalogue(txn).await?;
        match catalogue.view(collection) {
            Some(view) => self.view_refusal(txn, &catalogue, view).await,
            None => Ok(None),
        }
    }

    /// Why the active view `view` does not sync here, by its definition, its
    /// storage and its truncated mark.
    async fn view_refusal(
        &self,
        txn: &DbTxn,
        catalogue: &Catalogue,
        view: &CollectionVersion,
    ) -> Result<Option<SyncRefusal>> {
        let truncated = views::generation::read_record(&txn.headstore()?, view.root_id)
            .await?
            .truncated;
        let lenses = self.lens_store();
        Ok(view_sync_eligibility(view, &catalogue.held, lenses.as_ref(), truncated).await?)
    }

    /// Why the view `collection`, a name or a collection ID, does not sync
    /// in its generation of the definition `definition` here: the view's own
    /// refusal first, then the one that generation's definition gives when it
    /// is live (`defra.view.sync.eligibility.served_source_under_policy`,
    /// `.scope_refusal`, `.view_source_refusal`, `ViewEligibility`'s `GenOk`).
    /// What the receive gate goes by.
    pub(super) async fn view_generation_refusal_in(
        &self,
        txn: &DbTxn,
        collection: &str,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let catalogue = self.catalogue(txn).await?;
        self.generation_refusal(txn, &catalogue, collection, definition)
            .await
    }

    /// Why nothing of the definition `definition` of the view `collection`
    /// is sent: [`Self::view_generation_refusal_in`]'s causes, then a source
    /// of the served output that is gone or replaced
    /// (`defra.view.sync.eligibility.built_sources`). What a send and a pull
    /// answer go by.
    pub(super) async fn view_send_refusal_in(
        &self,
        txn: &DbTxn,
        collection: &str,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let catalogue = self.catalogue(txn).await?;
        let refusal = self
            .generation_refusal(txn, &catalogue, collection, definition)
            .await?;
        match (refusal, catalogue.view(collection)) {
            (None, Some(view)) => {
                served_sources_refusal(txn, &catalogue, view.root_id, definition).await
            }
            (refusal, _) => Ok(refusal),
        }
    }

    async fn generation_refusal(
        &self,
        txn: &DbTxn,
        catalogue: &Catalogue,
        collection: &str,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let Some(view) = catalogue.view(collection) else {
            return Ok(None);
        };
        if let Some(refusal) = self.view_refusal(txn, catalogue, view).await? {
            return Ok(Some(refusal));
        }
        self.live_generation_refusal_in(txn, catalogue, view.root_id, definition)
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
        let catalogue = self.catalogue(txn).await?;
        let Some(active) = catalogue.versions.iter().find(|version| {
            version.is_active && version.query.is_some() && version.root_id == view
        }) else {
            return Ok(None);
        };
        let lenses = self.lens_store();
        if let Some(refusal) = definition_refusal(active, &catalogue.held, lenses.as_ref()).await? {
            return Ok(Some(refusal));
        }
        if active.view_storage == ViewStorage::Dagless {
            return Ok(storage_refusal(active));
        }
        self.live_generation_refusal_in(txn, &catalogue, view, definition)
            .await
    }

    /// The refusal the definition itself gives of the generation of `definition`, when a live
    /// generation of the view `view`, the served one or the one being built,
    /// names it; `None` otherwise, so a definition no live generation names
    /// is refused as not served, after the view's own eligibility.
    async fn live_generation_refusal_in(
        &self,
        txn: &DbTxn,
        catalogue: &Catalogue,
        view: u32,
        definition: &str,
    ) -> Result<Option<SyncRefusal>> {
        let record = views::generation::read_record(&txn.headstore()?, view).await?;
        let live = [record.serving.as_ref(), record.building.as_ref()]
            .into_iter()
            .flatten()
            .any(|generation| generation.version_id == definition);
        let Some(version) = catalogue.definition(definition).filter(|_| live) else {
            return Ok(None);
        };
        Ok(definition_refusal(version, &catalogue.held, self.lens_store().as_ref()).await?)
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

/// The collection versions of one snapshot, read once for every question a
/// check asks of them.
pub(crate) struct Catalogue {
    versions: Vec<CollectionVersion>,
    /// The ones that resolve queries here: active and bound to a name.
    held: Vec<CollectionVersion>,
    registered: RapidHashMap<String, String>,
}

/// The catalogue of the newest committed schema version a check read.
///
/// Every write of a key a catalogue is read from advances that version in its
/// own transaction (`storage::keys::systemstore::SCHEMA_VERSION_KEY`), so two
/// snapshots with the same version have the same catalogue.
pub(crate) type KeptCatalogue = Atom<Option<(u64, Arc<Catalogue>)>>;

impl crate::database::DB {
    /// The catalogue `txn` reads. A writing transaction reads its own, as a
    /// definition change committed meanwhile must abort what it decides; a
    /// read-only one takes the kept one of its snapshot's schema version.
    async fn catalogue(&self, txn: &DbTxn) -> Result<Arc<Catalogue>> {
        let version = if txn.is_readonly()? && txn.pinned_version().is_none() {
            txn.schema_version().await?
        } else {
            None
        };
        let Some(version) = version else {
            return Ok(Arc::new(self.read_catalogue(txn).await?));
        };
        let kept = self.view_catalogue.peek(|kept| {
            kept.as_ref()
                .filter(|(of, _)| *of == version)
                .map(|(_, catalogue)| Arc::clone(catalogue))
        });
        if let Some(catalogue) = kept {
            return Ok(catalogue);
        }
        let catalogue = Arc::new(self.read_catalogue(txn).await?);
        self.view_catalogue.rcu(|kept| match kept {
            // A check on an older snapshot does not put the newer one out.
            Some((of, _)) if *of > version => kept.clone(),
            _ => Some((version, Arc::clone(&catalogue))),
        });
        Ok(catalogue)
    }

    async fn read_catalogue(&self, txn: &DbTxn) -> Result<Catalogue> {
        let versions = self.get_all_collection_versions_with_txn(txn).await?;
        let registered = registered_collection_names(&txn.systemstore()?).await?;
        let bound: RapidHashSet<&str> = registered.values().map(String::as_str).collect();
        let held = versions
            .iter()
            .filter(|version| version.is_active && bound.contains(version.version_id.as_str()))
            .cloned()
            .collect();
        Ok(Catalogue {
            versions,
            held,
            registered,
        })
    }
}

impl Catalogue {
    /// The view definition whose version ID is `version_id`.
    fn definition(&self, version_id: &str) -> Option<&CollectionVersion> {
        self.versions
            .iter()
            .find(|version| version.version_id == version_id && version.query.is_some())
    }

    /// The active view `collection` names: by the name it is registered
    /// under, which can differ from its definition's, or by collection ID.
    fn view(&self, collection: &str) -> Option<&CollectionVersion> {
        let named = self.registered.get(collection).and_then(|version_id| {
            self.versions
                .iter()
                .find(|version| version.version_id == *version_id)
        });
        let collection_id = named.map_or(collection, |version| version.collection_id.as_str());
        self.versions.iter().find(|version| {
            version.is_active && version.query.is_some() && version.collection_id == collection_id
        })
    }
}

/// Why the output the view `view` serves of `definition` may not be sent,
/// by the collections it was built from
/// (`defra.view.sync.eligibility.built_sources`). Asked only before a send:
/// a view-only peer's switch may fill a generation of the same definition
/// meanwhile.
async fn served_sources_refusal(
    txn: &DbTxn,
    catalogue: &Catalogue,
    view: u32,
    definition: &str,
) -> Result<Option<SyncRefusal>> {
    let record = views::generation::read_record(&txn.headstore()?, view).await?;
    let serving = record
        .serving
        .filter(|serving| serving.version_id == definition);
    let (Some(serving), Some(version)) = (serving, catalogue.definition(definition)) else {
        return Ok(None);
    };
    Ok(built_sources_refusal(version, &serving, &catalogue.held)?)
}
