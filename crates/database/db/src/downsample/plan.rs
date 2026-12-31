use super::parse::*;
use super::types::*;
use crate::error::{Error, Result};
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::{CollectionVersion, ScalarKind};

type CollectionLookup<'catalog> = dyn Fn(&str) -> Result<Option<CollectionVersion>> + 'catalog;

impl crate::database::DB {
    pub(super) fn downsample_depth(
        &self,
        collection_name: &str,
        memo: &mut RapidHashMap<String, usize>,
        visiting: &mut RapidHashSet<String>,
    ) -> Result<usize> {
        if let Some(depth) = memo.get(collection_name) {
            return Ok(*depth);
        }
        if !visiting.insert(collection_name.to_string()) {
            return Err(Error::Other(format!(
                "detected a downsample dependency cycle involving '{}'",
                collection_name
            )));
        }

        let depth = match self.get_collection(collection_name)? {
            Some(collection) => match &collection.schema().downsample_source {
                Some(source) => {
                    let parsed = parse_downsample_source_query(source)?;
                    1 + self.downsample_depth(&parsed.collection_name, memo, visiting)?
                }
                None => 0,
            },
            None => 0,
        };

        visiting.remove(collection_name);
        memo.insert(collection_name.to_string(), depth);
        Ok(depth)
    }

    fn validate_downsample_cycle(
        target_name: &str,
        source_name: &str,
        lookup: &CollectionLookup<'_>,
    ) -> Result<()> {
        let mut seen = RapidHashSet::new();
        let mut current_name = source_name.to_string();

        while seen.insert(current_name.clone()) {
            if current_name == target_name {
                return Err(Error::Other(format!(
                    "downsample collection '{}' can not depend on itself",
                    target_name
                )));
            }

            let Some(collection) = lookup(&current_name)? else {
                break;
            };
            let Some(query_source) = &collection.downsample_source else {
                break;
            };

            current_name = parse_downsample_source_query(query_source)?.collection_name;
        }

        Ok(())
    }

    pub(super) fn build_downsample_plan(
        &self,
        target: &CollectionVersion,
    ) -> Result<DownsamplePlan> {
        Self::build_downsample_plan_with(target, &|name| {
            Ok(self
                .get_collection(name)?
                .map(|collection| collection.schema().clone()))
        })
    }

    pub(super) fn build_downsample_plan_with(
        target: &CollectionVersion,
        lookup: &CollectionLookup<'_>,
    ) -> Result<DownsamplePlan> {
        let interval_raw = target.downsample_interval.clone().ok_or_else(|| {
            Error::Other(format!(
                "collection '{}' is not configured as a downsample collection",
                target.name
            ))
        })?;
        let interval_nanos = parse_positive_interval_nanos(&interval_raw).map_err(Error::Other)?;
        let time_field = target.downsample_time_field.clone().ok_or_else(|| {
            Error::Other(format!(
                "downsample collection '{}' is missing its time field",
                target.name
            ))
        })?;
        let retention_nanos = target
            .downsample_retention
            .as_deref()
            .map(parse_positive_retention_nanos)
            .transpose()
            .map_err(Error::Other)?;
        let query_source = target.downsample_source.as_ref().ok_or_else(|| {
            Error::Other(format!(
                "downsample collection '{}' is missing its source query",
                target.name
            ))
        })?;
        let parsed_source = parse_downsample_source_query(query_source)?;
        Self::validate_downsample_cycle(&target.name, &parsed_source.collection_name, lookup)?;

        let source = lookup(&parsed_source.collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(parsed_source.collection_name.clone()))?;
        source.require_history("a downsampled view")?;

        if !parsed_source.selected_fields.contains(time_field.as_str()) {
            return Err(Error::Other(format!(
                "downsample time field '{}.{}' must be selected from '{}'",
                source.name, time_field, source.name
            )));
        }
        require_scalar_kind(&source, &time_field, &[ScalarKind::NillableDateTime])?;

        require_scalar_kind(
            target,
            SERIES_FIELD,
            &[ScalarKind::NillableString, ScalarKind::DocID],
        )?;
        require_scalar_kind(target, "source_height", &[ScalarKind::NillableInt])?;
        require_scalar_kind(target, "window_start", &[ScalarKind::NillableDateTime])?;
        require_scalar_kind(target, "window_end", &[ScalarKind::NillableDateTime])?;

        let mut aggregate_fields = Vec::new();
        for field in supported_downsample_aggregate_fields() {
            let field_name = aggregate_field_name(field);
            if target.field_by_name(field_name).is_none() {
                continue;
            }

            match field {
                AggregateField::Count => {
                    require_scalar_kind(target, field_name, &[ScalarKind::NillableInt])?;
                }
                AggregateField::Avg => {
                    require_scalar_kind(
                        target,
                        field_name,
                        &[ScalarKind::NillableFloat64, ScalarKind::NillableFloat32],
                    )?;
                }
                AggregateField::Sum | AggregateField::Min | AggregateField::Max => {
                    require_numeric_field(target, field_name)?;
                }
            }
            aggregate_fields.push(field);
        }

        if aggregate_fields.is_empty() {
            return Err(Error::Other(format!(
                "downsample collection '{}' must define at least one aggregate field (count, sum, avg, min, max)",
                target.name
            )));
        }

        let passthrough_fields: Vec<String> = target
            .fields
            .iter()
            .filter(|field| {
                !matches!(
                    field.name.as_str(),
                    "_docID"
                        | SERIES_FIELD
                        | "source_height"
                        | "window_start"
                        | "window_end"
                        | "count"
                        | "sum"
                        | "avg"
                        | "min"
                        | "max"
                )
            })
            .map(|field| field.name.clone())
            .collect();

        if passthrough_fields.iter().any(|field| field == &time_field) {
            return Err(Error::Other(format!(
                "downsample time field '{}.{}' can not also be a passthrough field",
                source.name, time_field
            )));
        }

        for field_name in &passthrough_fields {
            if !parsed_source.selected_fields.contains(field_name) {
                return Err(Error::Other(format!(
                    "downsample passthrough field '{}.{}' must be selected from '{}'",
                    target.name, field_name, source.name
                )));
            }

            let source_field = source.field_by_name(field_name).ok_or_else(|| {
                Error::Other(format!(
                    "downsample source collection '{}' does not define field '{}'",
                    source.name, field_name
                ))
            })?;
            let target_field = target.field_by_name(field_name).ok_or_else(|| {
                Error::Other(format!(
                    "downsample collection '{}' does not define field '{}'",
                    target.name, field_name
                ))
            })?;

            if source_field.kind != target_field.kind {
                return Err(Error::Other(format!(
                    "downsample passthrough field '{}.{}' must match the source field type",
                    target.name, field_name
                )));
            }
        }

        let source_kind = if let Some(child_interval) = &source.downsample_interval {
            // A child contributes its entire count and sum. Once aggregated,
            // it cannot be split across a parent boundary.
            let child_nanos =
                parse_positive_interval_nanos(child_interval).map_err(Error::Other)?;
            if interval_nanos % child_nanos != 0 {
                return Err(Error::Other(format!(
                    "downsample interval '{interval_raw}' for '{}' must be a whole multiple of source interval '{child_interval}'",
                    target.name
                )));
            }
            if !parsed_source.selected_fields.contains("window_end") {
                return Err(Error::Other(format!(
                    "downsample source query for '{}' must select 'window_end' when chaining from another downsample collection",
                    target.name
                )));
            }
            require_scalar_kind(&source, "source_height", &[ScalarKind::NillableInt])?;
            require_scalar_kind(&source, "window_start", &[ScalarKind::NillableDateTime])?;
            require_scalar_kind(&source, "window_end", &[ScalarKind::NillableDateTime])?;

            if aggregate_fields
                .iter()
                .any(|field| matches!(field, AggregateField::Count | AggregateField::Avg))
            {
                require_scalar_kind(&source, "count", &[ScalarKind::NillableInt])?;
            }
            if aggregate_fields
                .iter()
                .any(|field| matches!(field, AggregateField::Sum | AggregateField::Avg))
            {
                require_numeric_field(&source, "sum")?;
            }
            if aggregate_fields.contains(&AggregateField::Min) {
                require_numeric_field(&source, "min")?;
            }
            if aggregate_fields.contains(&AggregateField::Max) {
                require_numeric_field(&source, "max")?;
            }

            SourceKind::Downsample
        } else {
            let passthrough_set: RapidHashSet<&str> =
                passthrough_fields.iter().map(String::as_str).collect();
            let mut numeric_candidates: Vec<String> = parsed_source
                .selected_fields
                .iter()
                .filter(|field_name| field_name.as_str() != time_field)
                .filter(|field_name| !passthrough_set.contains(field_name.as_str()))
                .filter(|field_name| {
                    source
                        .field_by_name(field_name)
                        .map(|field| field.kind.is_numeric())
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            numeric_candidates.sort();

            let measure_field = if numeric_candidates.iter().any(|field| field == "value") {
                "value".to_string()
            } else if numeric_candidates.len() == 1 {
                numeric_candidates[0].clone()
            } else {
                return Err(Error::Other(format!(
                    "downsample source '{}' must select exactly one numeric measure field",
                    source.name
                )));
            };

            if passthrough_set.contains(measure_field.as_str()) {
                return Err(Error::Other(format!(
                    "downsample measure field '{}.{}' can not also be a passthrough field",
                    source.name, measure_field
                )));
            }

            SourceKind::Raw { measure_field }
        };

        Ok(DownsamplePlan {
            target: target.clone(),
            source,
            interval_raw,
            interval_nanos,
            time_field,
            retention_nanos,
            passthrough_fields,
            aggregate_fields,
            source_kind,
        })
    }

    /// Whether a downsample view reads this collection's commit history.
    /// Each of its commits is a sample, so a re-written value is data.
    pub(crate) fn is_downsample_source(&self, collection_name: &str) -> Result<bool> {
        Ok(!self
            .downsample_plans(None, Some(collection_name))?
            .is_empty())
    }

    /// [`Self::is_downsample_source`], counting the downsamples in `staged`,
    /// which the writing transaction created.
    pub(crate) fn is_downsample_source_with(
        &self,
        source: &crate::Collection,
        staged: &[crate::Collection],
    ) -> Result<bool> {
        Ok(self.is_downsample_source(source.name())?
            || !self.staged_downsample_plans(source, staged)?.is_empty())
    }

    /// The plans of the downsamples in `staged` that read `source`. `staged`
    /// holds collections the writing transaction created, so a source is
    /// looked up among them and `source` before the committed catalog.
    pub(super) fn staged_downsample_plans(
        &self,
        source: &crate::Collection,
        staged: &[crate::Collection],
    ) -> Result<Vec<DownsamplePlan>> {
        let lookup = |name: &str| -> Result<Option<CollectionVersion>> {
            if let Some(target) = staged.iter().find(|target| target.name() == name) {
                return Ok(Some(target.schema().clone()));
            }
            if source.name() == name {
                return Ok(Some(source.schema().clone()));
            }
            Ok(self
                .get_collection(name)?
                .map(|collection| collection.schema().clone()))
        };
        let mut plans = Vec::new();
        for target in staged {
            let reads = target
                .schema()
                .downsample_source
                .as_ref()
                .map(parse_downsample_source_query)
                .transpose()?
                .is_some_and(|parsed| parsed.collection_name == source.name());
            if reads {
                plans.push(Self::build_downsample_plan_with(target.schema(), &lookup)?);
            }
        }
        Ok(plans)
    }

    pub(super) fn downsample_plans(
        &self,
        names_filter: Option<&RapidHashSet<String>>,
        source_name_filter: Option<&str>,
    ) -> Result<Vec<DownsamplePlan>> {
        let collections: Vec<CollectionVersion> = self.collections.peek(|cache| {
            cache
                .values()
                .filter_map(|collection| {
                    let schema = collection.schema();
                    schema.downsample_interval.as_ref()?;
                    if names_filter.is_some_and(|names| !names.contains(&schema.name)) {
                        return None;
                    }
                    Some(schema.clone())
                })
                .collect()
        });

        let mut plans = Vec::new();
        for collection in collections {
            let plan = self.build_downsample_plan(&collection)?;
            if source_name_filter.is_some_and(|name| name != plan.source.name) {
                continue;
            }
            plans.push(plan);
        }

        Ok(plans)
    }

    pub fn validate_downsample_collection(&self, collection: &CollectionVersion) -> Result<()> {
        let _ = self.build_downsample_plan(collection)?;
        Ok(())
    }

    pub(crate) async fn validate_downsamples_with_txn(
        &self,
        txn: &crate::txn::DbTxn,
        collections: &[CollectionVersion],
    ) -> Result<()> {
        if collections
            .iter()
            .all(|col| col.downsample_interval.is_none())
        {
            return Ok(());
        }
        let mut versions = self.get_all_collection_versions_with_txn(txn).await?;
        versions.extend(
            txn.created_downsamples()
                .into_iter()
                .map(|collection| collection.schema().clone()),
        );
        for collection in collections {
            if collection.downsample_interval.is_some() {
                Self::build_downsample_plan_with(collection, &|name| {
                    Ok(txn
                        .cached_collection(name)
                        .map(|collection| collection.schema().clone())
                        .or_else(|| {
                            versions
                                .iter()
                                .find(|col| col.is_active && col.name == name)
                                .cloned()
                        }))
                })
                .map_err(|error| Error::InvalidViewDownsample(Box::new(error)))?;
            }
        }
        Ok(())
    }

    pub fn local_downsample_targets_for_source(
        &self,
        source_collection_name: &str,
    ) -> Result<Vec<String>> {
        let mut targets = self
            .downsample_plans(None, Some(source_collection_name))?
            .into_iter()
            .map(|plan| plan.target.name)
            .collect::<Vec<_>>();
        targets.sort();
        targets.dedup();
        Ok(targets)
    }

    pub fn replicated_downsample_source_skip_reason(
        &self,
        source_collection: &CollectionVersion,
    ) -> Result<Option<String>> {
        let targets = self.local_downsample_targets_for_source(&source_collection.name)?;
        if targets.is_empty() {
            return Ok(None);
        }

        Ok(Some(format!(
            "replicated writes into downsample source '{}' are not supported; downsample source collections are local-only (targets: {})",
            source_collection.name,
            targets.join(", ")
        )))
    }
}
