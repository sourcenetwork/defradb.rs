//! Source sample building and window aggregation for downsample execution.

use super::parse::*;
use super::types::*;
use crate::error::{Error, Result};
use chrono::{DateTime, FixedOffset};
use document::CommitRow;
use rapidhash::RapidHashSet;
use std::collections::BTreeMap;

impl crate::database::DB {
    pub(super) fn build_raw_source_samples(
        &self,
        plan: &DownsamplePlan,
        measure_field: &str,
        commits: Vec<CommitRow>,
    ) -> Result<Vec<SourceSample>> {
        let needed = RapidHashSet::from_iter([plan.time_field.as_str(), measure_field]);
        let grouped = group_commit_values_by_height(commits, &needed);
        let mut samples = Vec::new();

        for (height, values) in grouped {
            let time = values
                .get(&plan.time_field)
                .and_then(normal_value_to_time)
                .ok_or_else(|| {
                    Error::Other(format!(
                        "downsample source '{}.{}' must be updated alongside '{}' at commit height {}",
                        plan.source.name, plan.time_field, measure_field, height
                    ))
                })?;
            let measure = values
                .get(measure_field)
                .and_then(normal_value_to_numeric)
                .ok_or_else(|| {
                    Error::Other(format!(
                        "downsample source '{}.{}' must be numeric at commit height {}",
                        plan.source.name, measure_field, height
                    ))
                })?;

            samples.push(SourceSample {
                height,
                time,
                coverage_end: None,
                count: 1,
                sum: Some(measure),
                min: Some(measure),
                max: Some(measure),
            });
        }

        Ok(samples)
    }

    pub(super) fn build_rollup_source_samples(
        &self,
        plan: &DownsamplePlan,
        commits: Vec<CommitRow>,
    ) -> Result<Vec<SourceSample>> {
        let mut needed = RapidHashSet::from_iter([plan.time_field.as_str(), "window_end"]);
        for field in &plan.aggregate_fields {
            match field {
                AggregateField::Count => {
                    needed.insert("count");
                }
                AggregateField::Sum => {
                    needed.insert("sum");
                }
                AggregateField::Avg => {
                    needed.insert("count");
                    needed.insert("sum");
                }
                AggregateField::Min => {
                    needed.insert("min");
                }
                AggregateField::Max => {
                    needed.insert("max");
                }
            }
        }

        let grouped = group_commit_values_by_height(commits, &needed);
        let mut samples = Vec::new();

        for (height, values) in grouped {
            let time = values
                .get(&plan.time_field)
                .and_then(normal_value_to_time)
                .ok_or_else(|| {
                    Error::Other(format!(
                        "downsample source '{}.{}' must be present at commit height {}",
                        plan.source.name, plan.time_field, height
                    ))
                })?;
            let coverage_end = values
                .get("window_end")
                .and_then(normal_value_to_time)
                .ok_or_else(|| {
                    Error::Other(format!(
                        "downsample source '{}.window_end' must be present at commit height {}",
                        plan.source.name, height
                    ))
                })?;

            let count = if plan
                .aggregate_fields
                .iter()
                .any(|field| matches!(field, AggregateField::Count | AggregateField::Avg))
            {
                values
                    .get("count")
                    .and_then(|value| value.as_int())
                    .ok_or_else(|| {
                        Error::Other(format!(
                            "downsample source '{}.count' must be present at commit height {}",
                            plan.source.name, height
                        ))
                    })?
            } else {
                0
            };

            let sum = if plan
                .aggregate_fields
                .iter()
                .any(|field| matches!(field, AggregateField::Sum | AggregateField::Avg))
            {
                Some(
                    values
                        .get("sum")
                        .and_then(normal_value_to_numeric)
                        .ok_or_else(|| {
                            Error::Other(format!(
                                "downsample source '{}.sum' must be numeric at commit height {}",
                                plan.source.name, height
                            ))
                        })?,
                )
            } else {
                None
            };

            let min = if plan.aggregate_fields.contains(&AggregateField::Min) {
                Some(
                    values
                        .get("min")
                        .and_then(normal_value_to_numeric)
                        .ok_or_else(|| {
                            Error::Other(format!(
                                "downsample source '{}.min' must be numeric at commit height {}",
                                plan.source.name, height
                            ))
                        })?,
                )
            } else {
                None
            };

            let max = if plan.aggregate_fields.contains(&AggregateField::Max) {
                Some(
                    values
                        .get("max")
                        .and_then(normal_value_to_numeric)
                        .ok_or_else(|| {
                            Error::Other(format!(
                                "downsample source '{}.max' must be numeric at commit height {}",
                                plan.source.name, height
                            ))
                        })?,
                )
            } else {
                None
            };

            samples.push(SourceSample {
                height,
                time,
                coverage_end: Some(coverage_end),
                count,
                sum,
                min,
                max,
            });
        }

        Ok(samples)
    }

    pub(super) fn build_source_samples(
        &self,
        plan: &DownsamplePlan,
        commits: Vec<CommitRow>,
    ) -> Result<Vec<SourceSample>> {
        match &plan.source_kind {
            SourceKind::Raw { measure_field } => {
                self.build_raw_source_samples(plan, measure_field, commits)
            }
            SourceKind::Downsample => self.build_rollup_source_samples(plan, commits),
        }
    }

    pub(super) fn aggregate_samples_into_windows(
        &self,
        plan: &DownsamplePlan,
        samples: Vec<SourceSample>,
        complete_through: DateTime<FixedOffset>,
    ) -> Result<Vec<WindowAggregate>> {
        let complete_through_nanos = timestamp_nanos(&complete_through)?;
        let sum_requested = plan
            .aggregate_fields
            .iter()
            .any(|field| matches!(field, AggregateField::Sum | AggregateField::Avg));
        let mut pending: BTreeMap<i64, PendingWindowAggregate> = BTreeMap::new();
        // A child series publishes closed windows in order, omitting empty
        // ones. Its latest end also closes earlier parents with a gap at
        // the tail. Wall time alone says nothing about a delayed child.
        let mut covered_through = i64::MIN;

        // Samples arrive in commit-height order. Saving a height is safe
        // only if all earlier samples belong to this or an earlier bucket.
        // Check even open buckets before publishing any completed window.
        let mut previous_start = i64::MIN;
        for sample in samples {
            let start_nanos = bucket_start_nanos(&sample.time, plan.interval_nanos)?;
            if start_nanos < previous_start {
                return Err(Error::Other(format!(
                    "downsample source '{}' moves back to an earlier window at commit height {}",
                    plan.source.name, sample.height
                )));
            }
            previous_start = start_nanos;
            let window_end_nanos =
                start_nanos
                    .checked_add(plan.interval_nanos)
                    .ok_or_else(|| {
                        Error::Other(format!(
                            "downsample interval '{}' overflowed a bucket boundary",
                            plan.interval_raw
                        ))
                    })?;

            let entry = pending
                .entry(start_nanos)
                .or_insert(PendingWindowAggregate {
                    count: 0,
                    sum: None,
                    min: None,
                    max: None,
                    source_height: sample.height,
                    window_end_nanos,
                });
            entry.count = entry.count.checked_add(sample.count).ok_or_else(|| {
                Error::Other(format!(
                    "downsample window count overflowed i64 at {}",
                    plan.target.name
                ))
            })?;
            entry.source_height = entry.source_height.max(sample.height);
            entry.window_end_nanos = window_end_nanos;
            if let Some(coverage_end) = sample.coverage_end {
                covered_through = covered_through.max(timestamp_nanos(&coverage_end)?);
            }

            // Do not accumulate a sum if the plan never reads it.
            if let Some(value) = sample.sum.filter(|_| sum_requested) {
                entry.sum = Some(match entry.sum {
                    Some(sum) => sum.add(value).ok_or_else(|| {
                        Error::Other(format!(
                            "downsample window sum overflowed i128 at {}",
                            plan.target.name
                        ))
                    })?,
                    None => match value {
                        NumericValue::Int(value) => WindowSum::Int(i128::from(value)),
                        NumericValue::Float(value) => WindowSum::Float(value),
                    },
                });
            }
            if let Some(value) = sample.min {
                entry.min = Some(entry.min.map_or(value, |min| min.min(value)));
            }
            if let Some(value) = sample.max {
                entry.max = Some(entry.max.map_or(value, |max| max.max(value)));
            }
        }

        let mut windows = Vec::new();
        for (window_start_nanos, aggregate) in pending {
            let is_complete = match &plan.source_kind {
                SourceKind::Raw { .. } => aggregate.window_end_nanos <= complete_through_nanos,
                SourceKind::Downsample => aggregate.window_end_nanos <= covered_through,
            };
            if !is_complete {
                continue;
            }

            // Convert only the completed total; the destination decides
            // whether it accepts the resulting numeric value.
            let (sum, avg) = match aggregate.sum {
                Some(sum) => {
                    let avg = (aggregate.count > 0).then(|| sum.as_f64() / aggregate.count as f64);
                    (Some(sum.to_value()), avg)
                }
                None => (None, None),
            };

            windows.push(WindowAggregate {
                count: aggregate.count,
                sum,
                avg,
                min: aggregate.min,
                max: aggregate.max,
                window_start: datetime_from_nanos(window_start_nanos)?,
                window_end: datetime_from_nanos(aggregate.window_end_nanos)?,
                source_height: i64::try_from(aggregate.source_height).map_err(|_| {
                    Error::Other("downsample source height exceeded i64".to_string())
                })?,
            });
        }

        Ok(windows)
    }
}

#[cfg(test)]
#[path = "../../tests/downsample/window_sum.rs"]
mod tests;
