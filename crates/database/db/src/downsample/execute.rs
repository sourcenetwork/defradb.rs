//! Downsample execution: per-document processing, persistence, and bootstrapping.

use super::parse::*;
use super::types::*;
use crate::block::heads::document::set_key;
use crate::error::{Error, Result};
use crate::txn::{DbTxn, LentTxn};
use chrono::Utc;
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::fetcher::CommitsQueryOptions;
use query::mutator::DocMutator;
use query::prepared::PreparedInputMemo;
use query::runner::DocFetcher;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;
use std::sync::Arc;
use storage::merge::head_set::Set;

#[derive(Clone)]
pub(crate) struct BootstrapInputs {
    pub(crate) memo: PreparedInputMemo,
    through: chrono::DateTime<chrono::FixedOffset>,
}

impl BootstrapInputs {
    pub(crate) fn new() -> Self {
        Self {
            memo: PreparedInputMemo::default(),
            through: Utc::now().fixed_offset(),
        }
    }
}

type WindowAttempt<'attempt> = (&'attempt LentTxn, &'attempt dyn DocMutator);

impl crate::database::DB {
    pub(super) async fn latest_doc_priority(&self, doc_id: &str) -> Result<u64> {
        let txn = self.new_txn(true).await?;
        Ok(Self::latest_doc_priority_in(&txn, doc_id)
            .await?
            .map_or(0, |(_, height)| height))
    }

    async fn latest_doc_priority_in(txn: &DbTxn, doc_id: &str) -> Result<Option<(u64, u64)>> {
        let systemstore = txn.systemstore()?;
        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(None);
        };

        // The ordinary head iterator is deliberately unvalidated. Closing a
        // window depends on *all* the source heads, including a new sibling at
        // the same priority. Validate the set key, not just the maximum.
        let Some(bytes) = txn.headstore()?.get(&set_key(doc_ref.doc_short_id)).await? else {
            return Ok(None);
        };
        let heads = Set::read(&bytes)
            .ok_or_else(|| Error::Other("a stored head set is malformed".into()))?;
        let highest = heads
            .live()
            .map(|(_, priority)| priority)
            .max()
            .unwrap_or(0);
        Ok((highest > 0).then_some((doc_ref.doc_short_id, highest)))
    }

    pub(super) async fn load_source_documents(
        &self,
        collection: &CollectionVersion,
    ) -> Result<Vec<Document>> {
        let source_collection = self
            .get_collection(&collection.name)?
            .ok_or_else(|| Error::CollectionNotFound(collection.name.clone()))?;
        let txn = self.new_txn(true).await?;
        let datastore = txn.datastore()?;
        let systemstore = txn.systemstore()?;
        let result = source_collection
            .get_all_with_datastore(&datastore, &systemstore)
            .await;
        let _ = txn.discard();
        result
    }

    /// Find the downsample target document for a series by its
    /// `source_doc_id` field. Target DocIDs are genesis-derived (not
    /// seed-derived), so the series linkage field is the stable lookup key.
    pub(super) async fn find_downsample_target(
        self: &Arc<Self>,
        target_name: &str,
        series_doc_id: &str,
    ) -> Result<Option<Document>> {
        let txn = self.new_txn(true).await?;
        self.find_downsample_target_in_txn(
            &txn.datastore()?,
            &txn.systemstore()?,
            target_name,
            series_doc_id,
        )
        .await
    }

    /// Transaction-scoped variant of `find_downsample_target` for callers
    /// already holding datastore/systemstore views (write validation).
    pub(super) async fn find_downsample_target_in_txn(
        &self,
        datastore: &datastore::NamespaceView,
        systemstore: &datastore::NamespaceView,
        target_name: &str,
        series_doc_id: &str,
    ) -> Result<Option<Document>> {
        let Some(target_collection) = self.get_collection(target_name)? else {
            return Ok(None);
        };
        Self::load_series_target(datastore, systemstore, &target_collection, series_doc_id).await
    }

    pub(super) async fn load_series_target(
        datastore: &datastore::NamespaceView,
        systemstore: &datastore::NamespaceView,
        target_collection: &crate::Collection,
        series_doc_id: &str,
    ) -> Result<Option<Document>> {
        let Some(doc_id) = datastore
            .get(&target_collection.series_key(series_doc_id))
            .await
            .map_err(Error::from)?
        else {
            return Ok(None);
        };
        let doc_id =
            std::str::from_utf8(&doc_id).map_err(|error| Error::Other(error.to_string()))?;
        let doc_id = DocID::from_string(doc_id)?;
        target_collection
            .get_by_doc_id(datastore, systemstore, &doc_id)
            .await
    }

    pub(super) fn series_doc_id(&self, source_doc: &Document) -> Result<String> {
        self.series_doc_id_opt(source_doc)
            .ok_or_else(|| Error::Other("downsample source document is missing an id".to_string()))
    }

    /// Resolve the series identity of a downsample source, or `None` when
    /// the source has neither an explicit `source_doc_id` nor a DocID yet
    /// (a first-time create before its genesis identity is assigned).
    pub(super) fn series_doc_id_opt(&self, source_doc: &Document) -> Option<String> {
        source_doc
            .get(SERIES_FIELD)
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .or_else(|| source_doc.id().map(ToString::to_string))
    }

    fn set_field(
        &self,
        doc: &mut Document,
        modified_fields: &mut RapidHashSet<String>,
        field_name: &str,
        value: NormalValue,
        force_write: bool,
    ) {
        if force_write || doc.get(field_name) != Some(&value) {
            doc.set_unchecked(field_name.to_string(), value);
            modified_fields.insert(field_name.to_string());
        }
    }

    fn apply_window_to_target_doc(
        &self,
        plan: &DownsamplePlan,
        source_doc: &Document,
        doc: &mut Document,
        aggregate: &WindowAggregate,
        series_doc_id: &str,
    ) -> Result<RapidHashSet<String>> {
        let mut modified_fields = RapidHashSet::new();

        self.set_field(
            doc,
            &mut modified_fields,
            SERIES_FIELD,
            NormalValue::String(series_doc_id.to_string()),
            false,
        );
        self.set_field(
            doc,
            &mut modified_fields,
            "source_height",
            NormalValue::Int(aggregate.source_height),
            true,
        );
        self.set_field(
            doc,
            &mut modified_fields,
            "window_start",
            NormalValue::Time(aggregate.window_start),
            true,
        );
        self.set_field(
            doc,
            &mut modified_fields,
            "window_end",
            NormalValue::Time(aggregate.window_end),
            true,
        );

        for field_name in &plan.passthrough_fields {
            let value = source_doc.get(field_name).cloned().ok_or_else(|| {
                Error::Other(format!(
                    "downsample source '{}' is missing passthrough field '{}'",
                    plan.source.name, field_name
                ))
            })?;
            self.set_field(doc, &mut modified_fields, field_name, value, false);
        }

        for field in &plan.aggregate_fields {
            match field {
                AggregateField::Count => {
                    self.set_field(
                        doc,
                        &mut modified_fields,
                        "count",
                        NormalValue::Int(aggregate.count),
                        true,
                    );
                }
                AggregateField::Sum => {
                    let value = aggregate.sum.ok_or_else(|| {
                        Error::Other(format!(
                            "downsample window for '{}' is missing a sum value",
                            plan.target.name
                        ))
                    })?;
                    self.set_field(
                        doc,
                        &mut modified_fields,
                        "sum",
                        numeric_value_to_normal_value(&plan.target, "sum", value)?,
                        true,
                    );
                }
                AggregateField::Avg => {
                    let value = aggregate.avg.ok_or_else(|| {
                        Error::Other(format!(
                            "downsample window for '{}' is missing an avg value",
                            plan.target.name
                        ))
                    })?;
                    self.set_field(
                        doc,
                        &mut modified_fields,
                        "avg",
                        average_value_to_normal_value(&plan.target, "avg", value)?,
                        true,
                    );
                }
                AggregateField::Min => {
                    let value = aggregate.min.ok_or_else(|| {
                        Error::Other(format!(
                            "downsample window for '{}' is missing a min value",
                            plan.target.name
                        ))
                    })?;
                    self.set_field(
                        doc,
                        &mut modified_fields,
                        "min",
                        numeric_value_to_normal_value(&plan.target, "min", value)?,
                        true,
                    );
                }
                AggregateField::Max => {
                    let value = aggregate.max.ok_or_else(|| {
                        Error::Other(format!(
                            "downsample window for '{}' is missing a max value",
                            plan.target.name
                        ))
                    })?;
                    self.set_field(
                        doc,
                        &mut modified_fields,
                        "max",
                        numeric_value_to_normal_value(&plan.target, "max", value)?,
                        true,
                    );
                }
            }
        }

        Ok(modified_fields)
    }

    /// A retry must replay the reads and the fold, not just a captured target
    /// write. As for AddView, all windows for this source use the same snapshot
    /// and cutoff. Only the answers to external input requests survive a retry.
    async fn refresh_source(
        self: &Arc<Self>,
        context: &RequestContext,
        plan: &DownsamplePlan,
        source_id: &DocID,
        through: chrono::DateTime<chrono::FixedOffset>,
    ) -> Result<()> {
        let inputs = PreparedInputMemo::default();
        let request = Arc::new((context.clone(), plan.clone(), source_id.clone()));
        loop {
            let db = self.clone();
            let work = request.clone();
            let memo = inputs.clone();
            let result = self
                .transact_db_with_txn(move |txn| {
                    let work = work.clone();
                    let db = db.clone();
                    let memo = memo.clone();
                    Box::pin(async move {
                        let (context, plan, id) = work.as_ref();
                        let mutator =
                            crate::write::autocommit::BatchMutator::new_with_prepared_inputs(
                                db.clone(),
                                txn.clone(),
                                Some(memo),
                                txn.acp_registration_projection(),
                            );
                        let Some(source) = mutator
                            .get_for_update(&plan.source.name, id)
                            .await
                            .map_err(Error::Query)?
                        else {
                            return Ok(());
                        };
                        db.process_source_doc_for_plan(
                            context,
                            plan,
                            &source,
                            through,
                            (txn, &mutator),
                        )
                        .await
                    })
                })
                .await;
            match result {
                Err(Error::Query(query::error::QueryError::NeedsInput(wave))) => {
                    let mutator = crate::AutoCommitMutator::new(self.clone())
                        .with_prepared_inputs_value(inputs.clone());
                    inputs
                        .answer_wave(&wave, |requests| {
                            mutator.resolve_prepared_inputs_as(context, requests)
                        })
                        .await
                        .map_err(Error::Query)?;
                }
                result => return result,
            }
        }
    }

    async fn process_source_doc_for_plan(
        self: &Arc<Self>,
        context: &RequestContext,
        plan: &DownsamplePlan,
        source_doc: &Document,
        complete_through: chrono::DateTime<chrono::FixedOffset>,
        (txn, mutator): WindowAttempt<'_>,
    ) -> Result<()> {
        let Some(source_doc_id) = source_doc.id() else {
            return Ok(());
        };
        let source_doc_id = source_doc_id.to_string();
        let Some((source, latest_source_priority)) =
            Self::latest_doc_priority_in(txn, &source_doc_id).await?
        else {
            return Ok(());
        };

        let series_doc_id = self.series_doc_id(source_doc)?;

        let (target, datastore, systemstore) =
            crate::collection::loader::get_collection_with_lazy_load(txn, &plan.target.name)
                .await?;
        // The series lookup also validates an absent key: a competing create
        // makes this attempt start again against the winning document.
        let current_target =
            Self::load_series_target(&datastore, &systemstore, &target, &series_doc_id).await?;
        // A purge retires the short ID even if the next genesis yields the
        // same public ID. Read the owner in the same attempt as the heads.
        let history_key = target.series_history_key(&series_doc_id);
        let owner = datastore.get(&history_key).await?;
        let same_history = owner.as_deref() == Some(source.to_be_bytes().as_slice());
        if let Some(bytes) = owner
            .as_deref()
            .filter(|_| !same_history && current_target.is_some())
        {
            let former = u64::from_be_bytes(
                bytes
                    .try_into()
                    .map_err(|_| Error::Other("invalid downsample history owner".into()))?,
            );
            // Two live sources naming the same explicit series are not a purge.
            if crate::docid::map::get_doc_id(&systemstore, former)
                .await?
                .is_some()
            {
                return Err(Error::Other(format!(
                    "downsample series '{series_doc_id}' already has a live source"
                )));
            }
        }
        let published_height = current_target
            .as_ref()
            .and_then(|doc| doc.get("source_height"))
            .and_then(NormalValue::as_int)
            .and_then(|value| u64::try_from(value).ok())
            .unwrap_or(0);
        let processed_height = if same_history { published_height } else { 0 };
        let current_window_start = current_target
            .as_ref()
            .and_then(|doc| doc.get("window_start"))
            .and_then(normal_value_to_time);

        if processed_height >= latest_source_priority {
            return Ok(());
        }

        let options = CommitsQueryOptions {
            doc_id: Some(source_doc_id.clone()),
            height_start: Some(processed_height.saturating_add(1)),
            // Exclusive; `None` means unbounded, so a tip at the reserved
            // height still reads its own block instead of overflowing.
            height_end: latest_source_priority.checked_add(1),
            ..Default::default()
        };
        let commits = crate::read::doc::DbDocFetcher::lent(txn)
            .get_commits(&options)
            .await
            .map_err(Error::Query)?;

        let mut samples = self.build_source_samples(plan, commits)?;
        if let Some(previous) = current_target.as_ref().filter(|_| !same_history) {
            // A replacement can repeat the genesis. Skip only the prefix
            // covered by closed windows, never a later out-of-order sample.
            let end = previous
                .get("window_end")
                .and_then(normal_value_to_time)
                .ok_or_else(|| Error::Other("downsample target is missing window_end".into()))?;
            let covered = samples
                .iter()
                .take_while(|sample| sample.time < end)
                .count();
            // Adopt a pre-upgrade target without rewriting it when its cursor
            // exactly matches the covered prefix. Never bind the old height
            // to a shorter history just because its genesis was replayed.
            if owner.is_none()
                && covered == samples.len()
                && samples
                    .last()
                    .is_some_and(|last| last.height == published_height)
            {
                datastore.set(&history_key, &source.to_be_bytes()).await?;
                return Ok(());
            }
            samples.drain(..covered);
        }
        if samples.is_empty() {
            return Ok(());
        }

        let windows = self.aggregate_samples_into_windows(plan, samples, complete_through)?;
        if windows.is_empty() {
            return Ok(());
        }

        if let Some(current_window_start) = current_window_start {
            let current_window_start_nanos = timestamp_nanos(&current_window_start)?;
            let first_window_start_nanos = timestamp_nanos(&windows[0].window_start)?;
            if first_window_start_nanos <= current_window_start_nanos {
                return Err(Error::Other(format!(
                    "downsample source '{}' produced out-of-order timestamps for series '{}'; late data for already-closed windows is not yet supported",
                    plan.source.name, series_doc_id
                )));
            }
        }

        let writer = WindowWrite {
            db: self,
            context,
            plan,
            source_doc,
            series_doc_id: &series_doc_id,
        };
        let mut existing = current_target;
        let mut windows = windows.into_iter().peekable();
        let mut resume = same_history;
        while let Some(window) = windows.next() {
            let id = writer
                .write(mutator, existing.take(), &window, resume)
                .await?;
            resume = true;
            if windows.peek().is_some() {
                existing = mutator
                    .get_for_update(&plan.target.name, &id)
                    .await
                    .map_err(Error::Query)?;
            }
        }
        if !same_history {
            datastore.set(&history_key, &source.to_be_bytes()).await?;
        }
        Ok(())
    }

    async fn bootstrap_downsample_plan(
        self: &Arc<Self>,
        context: &RequestContext,
        plan: &DownsamplePlan,
    ) -> Result<()> {
        let now = Utc::now().fixed_offset();
        for source_doc in self.load_source_documents(&plan.source).await? {
            if let Some(id) = source_doc.id() {
                self.refresh_source(context, plan, id, now).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn bootstrap_downsamples_with_txn(
        self: &Arc<Self>,
        txn: &LentTxn,
        context: &RequestContext,
        created: &[CollectionVersion],
        inputs: &BootstrapInputs,
    ) -> Result<()> {
        let versions = self.get_all_collection_versions_with_txn(txn).await?;
        let lookup = |name: &str| {
            Ok(versions
                .iter()
                .find(|col| col.is_active && col.name == name)
                .cloned())
        };
        let fetcher = crate::read::doc::DbDocFetcher::lent(txn);
        let mutator =
            crate::write::doc::DbDocMutator::lent_with_broadcaster(self.clone(), txn, None)
                .with_prepared_inputs_value(inputs.memo.clone());
        let mut first_miss = None;
        for target in created {
            if target.downsample_interval.is_none() {
                continue;
            }
            let plan = Self::build_downsample_plan_with(target, &lookup)?;
            for source in fetcher
                .get_all(&plan.source.name)
                .await
                .map_err(Error::Query)?
            {
                if let Err(error) = self
                    .process_source_doc_for_plan(
                        context,
                        &plan,
                        &source,
                        inputs.through,
                        (txn, &mutator),
                    )
                    .await
                {
                    match error {
                        Error::Query(query::error::QueryError::NeedsInput(request)) => {
                            first_miss.get_or_insert(request);
                        }
                        error => return Err(error),
                    }
                }
            }
        }
        match first_miss {
            Some(request) => Err(Error::Query(query::error::QueryError::NeedsInput(request))),
            None => Ok(()),
        }
    }

    /// [`Self::bootstrap_downsamples_as`] in [`RequestContext::ambient`].
    pub async fn bootstrap_downsamples(self: &Arc<Self>, names: Option<&[String]>) -> Result<()> {
        self.bootstrap_downsamples_as(&RequestContext::ambient(), names)
            .await
    }

    /// Downsample every source document of the plans `names` selects (all of
    /// them for `None`), writing the windows in `context`.
    pub async fn bootstrap_downsamples_as(
        self: &Arc<Self>,
        context: &RequestContext,
        names: Option<&[String]>,
    ) -> Result<()> {
        let name_set = names.map(|names| names.iter().cloned().collect::<RapidHashSet<_>>());
        let mut plans = self.downsample_plans(name_set.as_ref(), None)?;

        let mut memo = RapidHashMap::new();
        let mut visiting = RapidHashSet::new();
        plans.sort_by_key(|plan| {
            self.downsample_depth(&plan.target.name, &mut memo, &mut visiting)
                .unwrap_or(usize::MAX)
        });

        for plan in plans {
            self.bootstrap_downsample_plan(context, &plan).await?;
        }

        Ok(())
    }

    // Only the downsample task drives this, and that task is native-only.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) async fn process_downsample_update(
        self: &Arc<Self>,
        collection_id: &str,
        doc_id: &str,
    ) -> Result<()> {
        let collection = self
            .find_collection_by_id(collection_id)?
            .ok_or_else(|| Error::CollectionNotFound(collection_id.to_string()))?;

        let plans = self.downsample_plans(None, Some(collection.name()))?;
        if plans.is_empty() {
            return Ok(());
        }

        let doc_id = DocID::from_string(doc_id)
            .map_err(|e| Error::Other(format!("invalid doc_id '{}': {}", doc_id, e)))?;
        // A source write downsamples in the background, for no request.
        let context = RequestContext::default();
        let now = Utc::now().fixed_offset();
        for plan in plans {
            self.refresh_source(&context, &plan, &doc_id, now).await?;
        }

        Ok(())
    }
}

/// One series in a publication attempt. Each write uses the preceding
/// window's target in that same transaction, including its derived DocID.
struct WindowWrite<'a> {
    db: &'a crate::DB,
    context: &'a RequestContext,
    plan: &'a DownsamplePlan,
    source_doc: &'a Document,
    series_doc_id: &'a str,
}

impl WindowWrite<'_> {
    async fn write(
        &self,
        mutator: &dyn DocMutator,
        existing: Option<Document>,
        aggregate: &WindowAggregate,
        same_history: bool,
    ) -> Result<DocID> {
        let target = &self.plan.target;
        let Some(mut doc) = existing else {
            let mut doc = Document::new(target.clone());
            doc.set_collection_version_id(target.version_id.clone());
            self.db.apply_window_to_target_doc(
                self.plan,
                self.source_doc,
                &mut doc,
                aggregate,
                self.series_doc_id,
            )?;
            let created = mutator
                .create_as(self.context, &target.name, doc)
                .await
                .map_err(Error::Query)?;
            return Ok(created.doc_id);
        };
        let id = doc
            .id()
            .cloned()
            .ok_or_else(|| Error::Other("downsample target has no document ID".into()))?;
        if same_history
            && doc
                .get("source_height")
                .and_then(NormalValue::as_int)
                .is_some_and(|height| height >= aggregate.source_height)
        {
            return Ok(id);
        }
        let modified = self.db.apply_window_to_target_doc(
            self.plan,
            self.source_doc,
            &mut doc,
            aggregate,
            self.series_doc_id,
        )?;
        doc.set_collection_version_id(target.version_id.clone());
        mutator
            .update_as(self.context, &target.name, doc, modified)
            .await
            .map_err(Error::Query)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::RegolithStore;

    impl crate::DB {
        // Drive the target writer directly with intentionally stale windows.
        async fn persist_window_update(
            self: &Arc<Self>,
            plan: &DownsamplePlan,
            source: &Document,
            series: &str,
            target: Option<&DocID>,
            aggregate: &WindowAggregate,
        ) -> Result<DocID> {
            let db = self.clone();
            let args = Arc::new((
                plan.clone(),
                source.clone(),
                series.to_owned(),
                target.cloned(),
                aggregate.clone(),
            ));
            self.transact_db_with_txn(move |txn| {
                let db = db.clone();
                let args = args.clone();
                Box::pin(async move {
                    let (plan, source_doc, series_doc_id, target, aggregate) = args.as_ref();
                    let mutator =
                        crate::write::autocommit::BatchMutator::new(db.clone(), txn.clone()).await;
                    let existing = match target {
                        Some(id) => mutator
                            .get_for_update(&plan.target.name, id)
                            .await
                            .map_err(Error::Query)?,
                        None => None,
                    };
                    WindowWrite {
                        db: &db,
                        context: &RequestContext::ambient(),
                        plan,
                        source_doc,
                        series_doc_id,
                    }
                    .write(&mutator, existing, aggregate, true)
                    .await
                })
            })
            .await
        }
    }

    #[test]
    fn concurrent_window_updates_keep_the_highest_source_height() {
        workers::block_on(async {
            let db = Arc::new(crate::DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            // Exercise persistence directly so background scheduling cannot hide a
            // stale processor behind a process-local series lock.
            db.add_collection(
                &defra_core::RequestContext::ambient(),
                "type Window {
                    source_doc_id: String
                    source_height: Int
                    window_start: DateTime
                    window_end: DateTime
                    count: Int
                }",
            )
            .await
            .unwrap();
            let target = db
                .get_collection("Window")
                .unwrap()
                .unwrap()
                .schema()
                .clone();
            let plan = DownsamplePlan {
                source: target.clone(),
                target,
                interval_raw: "1s".into(),
                interval_nanos: 1_000_000_000,
                time_field: "ts".into(),
                retention_nanos: None,
                passthrough_fields: vec![],
                aggregate_fields: vec![AggregateField::Count],
                source_kind: SourceKind::Raw {
                    measure_field: "value".into(),
                },
            };
            let source = Document::new(crate::common::schema::open_collection(&[]));
            let window = |height| WindowAggregate {
                count: height,
                sum: None,
                avg: None,
                min: None,
                max: None,
                window_start: chrono::DateTime::from_timestamp(height, 0)
                    .unwrap()
                    .fixed_offset(),
                window_end: chrono::DateTime::from_timestamp(height + 1, 0)
                    .unwrap()
                    .fixed_offset(),
                source_height: height,
            };
            let id = db
                .persist_window_update(&plan, &source, "series", None, &window(1))
                .await
                .unwrap();
            let high = window(10);
            let middle = window(9);
            let low = window(8);
            let (a, b, c) = futures::join!(
                db.persist_window_update(&plan, &source, "series", Some(&id), &high),
                db.persist_window_update(&plan, &source, "series", Some(&id), &middle),
                db.persist_window_update(&plan, &source, "series", Some(&id), &low),
            );
            for result in [a, b, c] {
                assert_eq!(result.unwrap(), id);
            }
            // A delayed processor must also be harmless after all races finish.
            db.persist_window_update(&plan, &source, "series", Some(&id), &window(2))
                .await
                .unwrap();
            let actual = crate::AutoCommitMutator::new(db)
                .get_for_update("Window", &id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(actual.get("source_height"), Some(&NormalValue::Int(10)));
            assert_eq!(actual.get("count"), Some(&NormalValue::Int(10)));
            assert_eq!(
                actual.get("window_start").and_then(normal_value_to_time),
                Some(high.window_start)
            );
        })
        .unwrap()
    }
}
