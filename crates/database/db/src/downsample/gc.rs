use super::parse::*;
use super::types::*;
use crate::error::{Error, Result};
use cid::Cid;
use defra_core::CrdtDelta;
use query::fetcher::CommitsQueryOptions;
use query::runner::DocFetcher;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::str;
use std::sync::Arc;
use storage::corekv::IterOptions;
use storage::keys::headstore::{HeadstoreDocKey, HeadstorePriorityKey};

impl crate::database::DB {
    async fn downsample_gc_cutoff_nanos(
        self: &Arc<Self>,
        plan: &DownsamplePlan,
        series_doc_id: &str,
    ) -> Result<Option<i64>> {
        let Some(retention_nanos) = plan.retention_nanos else {
            return Ok(None);
        };

        let Some(target_doc) = self
            .find_downsample_target(&plan.target.name, series_doc_id)
            .await?
        else {
            return Ok(None);
        };

        let window_end = target_doc
            .get("window_end")
            .and_then(normal_value_to_time)
            .ok_or_else(|| {
                Error::Other(format!(
                    "downsample target '{}.window_end' is missing or invalid",
                    plan.target.name
                ))
            })?;

        Ok(Some(
            timestamp_nanos(&window_end)?.saturating_sub(retention_nanos),
        ))
    }

    fn pruneable_source_heights(
        &self,
        plan: &DownsamplePlan,
        commits: &[document::CommitRow],
        cutoff_nanos: i64,
    ) -> Result<RapidHashSet<u64>> {
        let samples = self.build_source_samples(plan, commits.to_vec())?;
        let mut heights = RapidHashSet::new();
        for sample in samples {
            if source_sample_retention_time_nanos(&sample)? < cutoff_nanos {
                heights.insert(sample.height);
            }
        }
        Ok(heights)
    }

    /// The CIDs of the document's live heads, read in `headstore`'s
    /// transaction.
    async fn current_head_cids(
        headstore: &datastore::NamespaceView,
        doc_short_id: u64,
    ) -> Result<RapidHashSet<Cid>> {
        let mut iter = crate::block::heads::document::iterator(
            headstore,
            IterOptions::new().with_prefix(HeadstoreDocKey::document_prefix(doc_short_id)),
        )
        .await?;

        let mut cids = RapidHashSet::new();
        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            let Some(cid_str) = pair
                .key
                .split(|byte| *byte == b'/')
                .next_back()
                .and_then(|segment| str::from_utf8(segment).ok())
            else {
                continue;
            };
            let Ok(cid) = Cid::try_from(cid_str) else {
                continue;
            };
            cids.insert(cid);
        }
        iter.close().await.map_err(Error::Storage)?;
        Ok(cids)
    }

    fn parse_priority_entry(doc_short_id: u64, key: &[u8]) -> Option<(u64, Cid)> {
        let doc_prefix_len = HeadstorePriorityKey::document_prefix(doc_short_id).len();
        let cid_offset = HeadstorePriorityKey::cid_offset(doc_short_id);
        let priority_hex = key
            .get(doc_prefix_len..doc_prefix_len + 16)
            .and_then(|bytes| str::from_utf8(bytes).ok())?;
        let priority = u64::from_str_radix(priority_hex, 16).ok()?;
        let cid = key
            .get(cid_offset..)
            .and_then(|bytes| Cid::try_from(bytes).ok())?;
        Some((priority, cid))
    }

    /// Prune the source document's composites at `pruneable_heights`, in one
    /// engine-retried write transaction: the document, its heads and the
    /// owner scans are all read in it, and a conflict runs it again.
    async fn prune_source_doc_history(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        doc_id: &str,
        pruneable_heights: &RapidHashSet<u64>,
    ) -> Result<()> {
        if pruneable_heights.is_empty() {
            return Ok(());
        }
        let doc_id = doc_id.to_owned();
        let pruneable_heights = pruneable_heights.clone();
        let (db, context) = (Arc::clone(self), context.clone());
        self.transact_db(move |txn| {
            let (db, context) = (Arc::clone(&db), context.clone());
            let doc_id = doc_id.clone();
            let pruneable_heights = pruneable_heights.clone();
            Box::pin(async move {
                db.require_node_acp_in_txn(&context, txn.acpstore()?)
                    .await?;
                Self::prune_history_in(txn, &doc_id, &pruneable_heights).await
            })
        })
        .await
    }

    async fn prune_history_in(
        txn: &crate::txn::DbTxn,
        doc_id: &str,
        pruneable_heights: &RapidHashSet<u64>,
    ) -> Result<()> {
        let headstore = txn.headstore()?;
        let blockstore = txn.blockstore()?;
        let systemstore = txn.systemstore()?;
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(());
        };
        let doc_short_id = doc_ref.doc_short_id;
        let current_head_cids = Self::current_head_cids(&headstore, doc_short_id).await?;

        let mut iter = headstore
            .iterator(
                IterOptions::new().with_prefix(HeadstorePriorityKey::document_prefix(doc_short_id)),
            )
            .await
            .map_err(Error::from)?;
        let mut entries = Vec::new();
        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            if let Some((priority, cid)) = Self::parse_priority_entry(doc_short_id, &pair.key) {
                entries.push((pair.key, priority, cid));
            }
        }
        iter.close().await.map_err(Error::Storage)?;

        // Field blocks are indexed at their own field height, so only
        // composites are compared against the pruneable composite heights.
        let mut pruned_commits = Vec::new();
        let mut kept_commits = current_head_cids.clone();
        let mut field_entries = Vec::new();
        for (key, priority, cid) in entries {
            let block = crate::block::cleanup::load_block(&blockstore, &cid).await?;
            let Some(block) = block.filter(|block| matches!(block.delta, CrdtDelta::Composite(_)))
            else {
                field_entries.push((key, cid));
                continue;
            };
            if pruneable_heights.contains(&priority) && !current_head_cids.contains(&cid) {
                pruned_commits.push((key, cid, block));
            } else {
                kept_commits.insert(cid);
            }
        }
        let retained = crate::block::cleanup::referenced_blocks(&blockstore, kept_commits).await?;

        let mut deleted_commits = RapidHashSet::new();
        let mut pruned_fields = RapidHashSet::new();
        for (key, cid, block) in pruned_commits {
            headstore.delete(&key).await.map_err(Error::from)?;
            if !deleted_commits.insert(cid) {
                continue;
            }
            pruned_fields.extend(
                block
                    .links
                    .iter()
                    .flatten()
                    .map(|link| link.link)
                    .filter(|link| !retained.contains(link)),
            );
            crate::block::cleanup::delete_owned_commit(
                &blockstore,
                &systemstore,
                &cid,
                doc_id,
                &retained,
            )
            .await?;
        }

        for (key, cid) in field_entries {
            if pruned_fields.contains(&cid) {
                headstore.delete(&key).await.map_err(Error::from)?;
            }
        }
        Ok(())
    }

    async fn gc_source_doc_for_plans(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        plans: &[DownsamplePlan],
        source_doc: &document::Document,
    ) -> Result<()> {
        let Some(source_doc_id) = source_doc.id() else {
            return Ok(());
        };
        let source_doc_id = source_doc_id.to_string();
        let latest_source_priority = self.latest_doc_priority(&source_doc_id).await?;
        if latest_source_priority == 0 {
            return Ok(());
        }

        let commits = crate::LensedAutoCommitFetcher::new(self.clone())
            .get_commits(&CommitsQueryOptions {
                doc_id: Some(source_doc_id.clone()),
                height_start: Some(1),
                height_end: latest_source_priority.checked_add(1),
                ..Default::default()
            })
            .await
            .map_err(Error::Query)?;
        if commits.is_empty() {
            return Ok(());
        }

        let series_doc_id = self.series_doc_id(source_doc)?;
        let mut effective_pruneable_heights: Option<RapidHashSet<u64>> = None;

        for plan in plans {
            let Some(cutoff_nanos) = self
                .downsample_gc_cutoff_nanos(plan, &series_doc_id)
                .await?
            else {
                return Ok(());
            };
            let plan_pruneable_heights =
                self.pruneable_source_heights(plan, &commits, cutoff_nanos)?;
            effective_pruneable_heights = Some(match effective_pruneable_heights {
                Some(current) => current
                    .intersection(&plan_pruneable_heights)
                    .copied()
                    .collect(),
                None => plan_pruneable_heights,
            });
            if effective_pruneable_heights
                .as_ref()
                .is_some_and(RapidHashSet::is_empty)
            {
                return Ok(());
            }
        }

        if let Some(pruneable_heights) = effective_pruneable_heights {
            self.prune_source_doc_history(context, &source_doc_id, &pruneable_heights)
                .await?;
        }

        Ok(())
    }

    /// [`Self::gc_downsample_histories_as`] in [`defra_core::RequestContext::ambient`].
    pub async fn gc_downsample_histories(
        self: &Arc<Self>,
        options: Option<GcDownsampleHistoriesOptions>,
    ) -> Result<()> {
        self.gc_downsample_histories_as(&defra_core::RequestContext::ambient(), options)
            .await
    }

    pub async fn gc_downsample_histories_as(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        options: Option<GcDownsampleHistoriesOptions>,
    ) -> Result<()> {
        let names_filter = options
            .as_ref()
            .and_then(|options| options.names.as_ref())
            .map(|names| names.iter().cloned().collect::<RapidHashSet<_>>());

        let bootstrap_names = names_filter
            .as_ref()
            .map(|names| names.iter().cloned().collect::<Vec<_>>());
        self.bootstrap_downsamples_as(context, bootstrap_names.as_deref())
            .await?;

        let mut grouped_plans: RapidHashMap<String, Vec<DownsamplePlan>> = RapidHashMap::new();
        for plan in self.downsample_plans(None, None)? {
            grouped_plans
                .entry(plan.source.name.clone())
                .or_default()
                .push(plan);
        }

        for plans in grouped_plans.into_values() {
            if names_filter
                .as_ref()
                .is_some_and(|names| !plans.iter().any(|plan| names.contains(&plan.target.name)))
            {
                continue;
            }

            if plans.iter().any(|plan| plan.retention_nanos.is_none()) {
                tracing::debug!(
                    source = %plans[0].source.name,
                    "Skipping downsample GC because at least one local consumer has no retention policy"
                );
                continue;
            }

            let source = plans[0].source.clone();
            for source_doc in self.load_source_documents(&source).await? {
                self.gc_source_doc_for_plans(context, &plans, &source_doc)
                    .await?;
            }
        }

        Ok(())
    }
}
