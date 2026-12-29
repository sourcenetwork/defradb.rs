//! The database's side of a version pushed with its header alone
//! (`defra.view.sync.push.large_version`, `defra.view.sync.admission.complete`,
//! `.staged_reclaim`, `proofs/tla/ViewPush.tla`): its marker, the items a
//! fetch records under it, its admission once whole, and its drop; and the
//! pages this node answers another node's fetch with. Each call is one
//! snapshot read or one transaction; the fetch, its retries and every wait on
//! a peer stay at the network edge, which calls these on a database worker.

use std::sync::Arc;

use cid::Cid;
use defra_core::view_block::{GroupHeader, GroupingId};
use views::sync::{Admitted, GroupPage, ReceivedVersion, Staged, StagedMarker};

use crate::database::DB;
use crate::error::{Error, Result};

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
        let versions = Arc::new(vec![version]);
        let missing = self
            .view_missing_ancestors(
                view,
                definition.clone(),
                Arc::clone(&versions),
                Arc::new(Vec::new()),
            )
            .await?;
        if missing.is_empty() {
            let outcomes = self
                .admit_view_versions(view, definition, versions, Arc::new(Vec::new()))
                .await?;
            return Ok(match outcomes.first() {
                Some(Admitted::New | Admitted::Superseded) => TakenVersion::Held,
                Some(Admitted::NoGeneration) | None => TakenVersion::NotTaken,
            });
        }
        let Some(version) = versions.first() else {
            return Ok(TakenVersion::NotTaken);
        };
        let items = (0..)
            .zip(version.items.iter().map(|(_, bytes)| bytes.clone()))
            .collect();
        self.stage_view_version(
            view,
            version.header_cid,
            version.header.clone(),
            marker,
            items,
        )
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
        items: Vec<(u32, Vec<u8>)>,
    ) -> Result<TakenVersion> {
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
                views::sync::stage_version(&datastore, view, header_cid, marker).await?;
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

    /// Records `items`, each an output index and its checked bytes, under
    /// the staged version `header_cid` of the view `view`; returns `false`
    /// when it is no longer staged, and records nothing.
    pub async fn record_view_staged_items(
        self: &Arc<Self>,
        view: u32,
        header_cid: Cid,
        items: Vec<(u32, Vec<u8>)>,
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

    /// Drops the staged version `staged`, its marker and its items; with
    /// `keep_header` its header is kept, as for a version that became an
    /// ancestor of an admitted one.
    pub async fn drop_view_staged(
        self: &Arc<Self>,
        staged: Staged,
        keep_header: bool,
    ) -> Result<()> {
        let staged = Arc::new(staged);
        self.transact_db_with_txn(move |txn| {
            let staged = staged.clone();
            Box::pin(async move {
                views::sync::drop_staged(&txn.datastore()?, staged.view, &staged, keep_header)
                    .await?;
                Ok::<_, Error>(())
            })
        })
        .await
    }

    /// Admits `version`, a staged version now whole, as a pulled version is
    /// admitted, with `ancestors` the headers fetched to compare it; the
    /// admission deletes its marker and items. [`Admitted::NoGeneration`]
    /// leaves it staged.
    pub async fn admit_view_staged(
        self: &Arc<Self>,
        view: u32,
        version: ReceivedVersion,
        ancestors: Vec<(Cid, Vec<u8>)>,
    ) -> Result<Admitted> {
        let definition = version.header.view.to_string();
        let outcomes = self
            .admit_view_versions(
                view,
                definition,
                Arc::new(vec![version]),
                Arc::new(ancestors),
            )
            .await?;
        Ok(outcomes
            .into_iter()
            .next()
            .unwrap_or(Admitted::NoGeneration))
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
                .view_generation_refusal_in(&txn, collection_id, &serving.version_id)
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
