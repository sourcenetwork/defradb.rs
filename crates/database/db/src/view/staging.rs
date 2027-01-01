//! The database's side of a version pushed with its header alone
//! (`defra.view.sync.push.large_version`, `defra.view.sync.admission.complete`,
//! `.staged_reclaim`, `proofs/tla/ViewPush.tla`): its marker, the items a
//! fetch stores and records under it, its admission once whole, and its drop
//! (`proofs/tla/ViewStagedDrop.tla`); and the pages this node answers another
//! node's fetch with. Each call is one snapshot read or one transaction, but
//! for the drop, which is a transaction per page of items; the fetch, its retries and every wait on
//! a peer stay at the network edge, which calls these on a database worker.

use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use datastore::BasicTxn;
use defra_core::view_block::{GroupHeader, GroupingId};
use views::sync::{Admitted, GroupPage, ReceivedVersion, Staged, StagedItem, StagedMarker};

use crate::database::DB;
use crate::error::{Error, Result};
use crate::index::pages::{Page, PAGE_ITEMS};

/// What became of a version a peer pushed (`proofs/tla/ViewPush.tla`'s
/// `INV_TakenIsSaved`: only the first two answer the push as taken).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakenVersion {
    /// It was admitted, or was held already.
    Held,
    /// It is staged, to be admitted in the background.
    Staged,
    /// Nothing of it was saved: this node takes nothing of its definition
    /// any more.
    NotTaken,
}

impl DB {
    /// Takes `version`, pushed whole, whose `marker` names its view, the
    /// peer that pushed it and its header: admits it when the history it is
    /// compared by is local, and otherwise stages it with its items, so the
    /// peers are asked for that history in the background and not before the
    /// push is answered (`defra.view.sync.push.large_version`).
    pub async fn take_pushed_version(
        self: &Arc<Self>,
        view: u32,
        version: ReceivedVersion,
        marker: StagedMarker,
    ) -> Result<TakenVersion> {
        let definition = version.header.view.to_string();
        let compared = Arc::new(vec![(version.header_cid, version.header.clone())]);
        let missing = self
            .view_missing_ancestors(view, definition.clone(), compared, Arc::new(Vec::new()))
            .await?;
        if missing.is_empty() {
            let outcomes = self
                .admit_view_versions(
                    view,
                    definition,
                    Arc::new(vec![version]),
                    Arc::new(Vec::new()),
                )
                .await?;
            return Ok(match outcomes.first() {
                Some(Admitted::New | Admitted::Superseded) => TakenVersion::Held,
                Some(Admitted::NoGeneration) | None => TakenVersion::NotTaken,
            });
        }
        let items = (0..)
            .zip(version.items)
            .map(|(index, (cid, bytes))| StagedItem { index, cid, bytes })
            .collect();
        self.stage_view_version(view, version.header_cid, version.header, marker, items)
            .await
    }

    /// Stages the version `header_cid` of the view `view`, with `marker`
    /// naming its view, the peer that brings it in and its header, and with
    /// `items`, the checked items that came with it, in one transaction. A
    /// version already held in every live generation of its definition is
    /// not staged, nor is one no generation of which is live, or of a view
    /// this node's definitions refuse.
    pub async fn stage_view_version(
        self: &Arc<Self>,
        view: u32,
        header_cid: Cid,
        header: GroupHeader,
        marker: StagedMarker,
        items: Vec<StagedItem>,
    ) -> Result<TakenVersion> {
        let tag = rand::random::<u64>();
        let staged = Arc::new((header, marker, items));
        let db = Arc::clone(self);
        self.transact_db_with_txn(move |txn| {
            let (db, staged) = (db.clone(), staged.clone());
            Box::pin(async move {
                let (header, marker, items) = &*staged;
                let headstore = txn.headstore()?;
                let datastore = txn.datastore()?;
                let definition = header.view.to_string();
                if let Some(refusal) = db.view_take_refusal_in(txn, view, &definition).await? {
                    tracing::debug!(view, %refusal, "a version of an ineligible view is not staged");
                    return Ok::<_, Error>(TakenVersion::NotTaken);
                }
                let held = views::sync::held_everywhere(
                    &headstore,
                    &datastore,
                    view,
                    &definition,
                    header_cid,
                    header,
                )
                .await?;
                match held {
                    None => return Ok(TakenVersion::NotTaken),
                    Some(true) => return Ok(TakenVersion::Held),
                    Some(false) => {}
                }
                views::sync::stage_version(&datastore, view, header_cid, marker, tag).await?;
                views::sync::record_staged_items(&datastore, view, header_cid, items).await?;
                Ok(TakenVersion::Staged)
            })
        })
        .await
    }

    /// The staged version `header_cid` of the view `view` with the items
    /// fetched for it so far, from a snapshot read; `None` when it is not
    /// staged.
    pub async fn view_staged(&self, view: u32, header_cid: Cid) -> Result<Option<Staged>> {
        let txn = self.new_txn(true).await?;
        let result =
            async { Ok(views::sync::staged_version(&txn.datastore()?, view, header_cid).await?) }
                .await;
        let _ = txn.discard();
        result
    }

    /// The peer that brings in the staged version `header_cid` of the view
    /// `view`, from a snapshot read of its marker alone; `None` when it is not
    /// staged.
    pub async fn view_staged_sender(&self, view: u32, header_cid: Cid) -> Result<Option<String>> {
        let txn = self.new_txn(true).await?;
        let result =
            async { Ok(views::sync::staged_sender(&txn.datastore()?, view, header_cid).await?) }
                .await;
        let _ = txn.discard();
        result
    }

    /// Every version staged on this node, with its view's short ID and its
    /// marker, from a snapshot read: what the network edge resumes fetching
    /// once the peer starts.
    pub async fn view_staged_markers(&self) -> Result<Vec<(u32, Cid, StagedMarker)>> {
        let txn = self.new_txn(true).await?;
        let result =
            async { Ok(views::sync::staged_markers(&txn.datastore()?, None).await?) }.await;
        let _ = txn.discard();
        result
    }

    /// Stores `items`, checked items of the version, and records them under
    /// the staged version `header_cid` of the view `view`; returns `false`
    /// when it is no longer staged, and records nothing.
    pub async fn record_view_staged_items(
        self: &Arc<Self>,
        view: u32,
        header_cid: Cid,
        items: Vec<StagedItem>,
    ) -> Result<bool> {
        let items = Arc::new(items);
        self.transact_db_with_txn(move |txn| {
            let items = items.clone();
            Box::pin(async move {
                Ok::<_, Error>(
                    views::sync::record_staged_items(&txn.datastore()?, view, header_cid, &items)
                        .await?,
                )
            })
        })
        .await
    }

    /// Whether the staged version `staged` is held already in every live
    /// generation of its definition (`Some(true)`), or no generation of its
    /// definition is live (`None`), from a snapshot read.
    pub async fn view_staged_held(&self, staged: &Staged) -> Result<Option<bool>> {
        let txn = self.new_txn(true).await?;
        let result = async {
            Ok(views::sync::held_everywhere(
                &txn.headstore()?,
                &txn.datastore()?,
                staged.view,
                &staged.header.view.to_string(),
                staged.header_cid,
                &staged.header,
            )
            .await?)
        }
        .await;
        let _ = txn.discard();
        result
    }

    /// Drops the staged version `staged`, unless it was pushed again, dropped
    /// or admitted since it was read: marks it as being dropped, then deletes
    /// its items and last its marker, a page per transaction. With
    /// `keep_header` its header is kept, as for a version that became an
    /// ancestor of an admitted one. Returns whether the drop was started. One
    /// that stops midway, for an error or a restart, is finished by
    /// [`DB::finish_view_drop`].
    pub async fn drop_view_staged(
        self: &Arc<Self>,
        staged: Staged,
        keep_header: bool,
    ) -> Result<bool> {
        let staged = Arc::new(staged);
        let dropped = Arc::clone(&staged);
        let started = self
            .transact_db_with_txn(move |txn| {
                let staged = staged.clone();
                Box::pin(async move {
                    Ok::<_, Error>(
                        views::sync::begin_drop(&txn.datastore()?, &staged, keep_header).await?,
                    )
                })
            })
            .await?;
        if started {
            self.finish_view_drop(dropped.view, dropped.header_cid, &dropped.marker.collection)
                .await?;
        }
        Ok(started)
    }

    /// Deletes what is left of the version `header_cid` of the view `view`,
    /// whose collection ID is `collection`, if it is marked as being dropped,
    /// a page per transaction (`proofs/tla/ViewStagedDrop.tla`). A push of
    /// the version stops it.
    pub async fn finish_view_drop(
        &self,
        view: u32,
        header_cid: Cid,
        collection: &str,
    ) -> Result<()> {
        let mut size = PAGE_ITEMS;
        loop {
            let page = DropPage {
                view,
                header_cid,
                collection: collection.to_owned(),
            };
            if self.run_page(page, &mut size).await? {
                return Ok(());
            }
            workers::yield_now().await;
        }
    }

    /// Admits `staged`, a staged version now whole, from the item blocks
    /// stored for it, with `ancestors` the headers fetched to compare it; it
    /// leaves `Staged`, and [`DB::finish_view_drop`] deletes the item keys a
    /// large version leaves. The view's eligibility is read in the
    /// transaction, as [`DB::admit_view_versions`] does;
    /// [`Admitted::NoGeneration`] leaves it staged. `None`, with nothing
    /// admitted, when it changed since it was read.
    pub async fn admit_view_staged(
        self: &Arc<Self>,
        staged: Staged,
        ancestors: Vec<(Cid, Vec<u8>)>,
    ) -> Result<Option<Admitted>> {
        let db = Arc::clone(self);
        let version = Arc::new((staged, ancestors));
        self.transact_db_with_txn(move |txn| {
            let (db, version) = (db.clone(), version.clone());
            Box::pin(async move {
                let (staged, ancestors) = &*version;
                let definition = staged.header.view.to_string();
                if let Some(refusal) = db
                    .view_take_refusal_in(txn, staged.view, &definition)
                    .await?
                {
                    tracing::debug!(view = staged.view, %refusal, "a staged version of an ineligible view is not admitted");
                    return Ok(Some(Admitted::NoGeneration));
                }
                Ok::<_, Error>(
                    Box::pin(views::sync::admit_staged(
                        &txn.headstore()?,
                        &txn.datastore()?,
                        staged,
                        ancestors,
                    ))
                    .await?,
                )
            })
        })
        .await
    }

    /// The page this node answers a fetch of the group `grouping_id` of the
    /// view `collection_id` with, from output index `from`, within `budget`
    /// bytes, from snapshot reads: `None` when the view is not one this node
    /// holds and syncs, in the generation it serves too, or it serves no
    /// version of the group (`defra.view.sync.eligibility.ineligible`,
    /// `defra.view.sync.eligibility.scope_refusal`).
    pub async fn view_group_page(
        &self,
        collection_id: &str,
        grouping_id: GroupingId,
        from: u32,
        budget: usize,
    ) -> Result<Option<GroupPage>> {
        let Some(collection) = self.find_collection_by_id(collection_id)? else {
            return Ok(None);
        };
        let version = collection.schema().clone();
        if version.query.is_none() {
            return Ok(None);
        }
        let txn = self.new_txn(true).await?;
        let result = async {
            let record = views::generation::read_record(&txn.headstore()?, version.root_id).await?;
            let Some(serving) = record.serving else {
                return Ok(None);
            };
            if self
                .view_send_refusal_in(&txn, collection_id, &serving.version_id)
                .await?
                .is_some()
            {
                return Ok(None);
            }
            Ok(views::sync::group_page(
                &txn.headstore()?,
                &txn.datastore()?,
                version.root_id,
                grouping_id,
                from,
                budget,
            )
            .await?)
        }
        .await;
        let _ = txn.discard();
        result
    }
}

/// One page of a drop.
struct DropPage {
    view: u32,
    header_cid: Cid,
    collection: String,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Page for DropPage {
    type Output = bool;

    /// A view deleted and created again has a new short ID, and its versions
    /// the same blocks, so a drop under the old ID keeps them.
    async fn run(&mut self, txn: &mut BasicTxn, size: usize) -> Result<bool> {
        let current = crate::collection::load_persisted_collection_short_id(
            &txn.systemstore(),
            &self.collection,
        )
        .await?;
        let created_again = current.is_some_and(|current| current != self.view);
        Ok(views::sync::drop_page(
            &txn.headstore(),
            &txn.datastore(),
            self.view,
            self.header_cid,
            created_again,
            size,
        )
        .await?)
    }
}
