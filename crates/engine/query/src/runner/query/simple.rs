//! Non-planner execution path for simple queries.

use acp::Identity;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use schema::CollectionVersion;
use serde_json::Value as JsonValue;
use std::sync::Arc;
use tracing::{debug, warn};

use crate::document::documents_to_plan_docs;
use crate::error::Result;
use crate::mapper::Select;
use crate::planner::index_selection::{
    estimate_select, filter_to_index_scan, select_best_index_with_estimates, IndexEstimates,
};

use super::super::fetcher::FetcherWrapper;
use super::super::plan::{self, ScanSource};
use super::super::plan_drive;
use super::super::{DocFetcher, QueryRunner};

impl QueryRunner {
    /// Execute a simple query without nested selections.
    ///
    /// This is the optimized path that supports aggregations and grouping.
    pub(crate) async fn execute_simple_select(
        &self,
        select: &Select,
        fetcher: &dyn DocFetcher,
        collection: &Arc<CollectionVersion>,
        identity: Option<Did>,
        refusals: &mut Vec<crate::error::QueryError>,
    ) -> Result<JsonValue> {
        // Build document mapping first (needed for both paths)
        let mut mapping = plan::build_mapping(select, collection)?;
        // A selected row's legacy depth error must not reject a different
        // row. Never defer a value that can influence the plan's decisions.
        mapping.defer_json_errors = select.order_by.is_none()
            && select.group_by.is_none()
            && select
                .fields
                .iter()
                .all(|field| matches!(field, crate::mapper::Requestable::Field(_)))
            && select.filter.as_ref().is_none_or(|filter| {
                // referenced_fields also finds _alias under logical operators.
                !filter.referenced_fields().iter().any(|name| {
                    name == "_alias"
                        || collection
                            .field_by_name(name)
                            .is_some_and(|field| field.crdt_type.is_json())
                })
            });

        // A fetcher-backed scan streams documents one at a time, so it honours
        // show_deleted, the scan filter, and a downstream limit without ever
        // materializing the collection. doc_ids and index-scan lookups fetch
        // specific documents rather than scanning, so they stay materialized.
        let source = if select.show_deleted {
            ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
        } else if let Some(ref doc_ids) = select.doc_ids {
            // Deduplicate doc_ids while preserving order (Go compatibility)
            let mut seen = RapidHashSet::new();
            let unique_ids: Vec<String> = doc_ids
                .iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect();
            let result = fetcher
                .get_by_ids(&select.collection_name, &unique_ids)
                .await?;
            let missing = result.missing_ids();
            if !missing.is_empty() {
                warn!(
                    collection = %select.collection_name,
                    missing_ids = ?missing,
                    requested_count = unique_ids.len(),
                    found_count = result.docs().len(),
                    "Some requested documents were not found"
                );
            }
            ScanSource::Docs(documents_to_plan_docs(&result.into_docs(), &mapping)?)
        } else if crate::plan::ScanNode::point_id_for(None, select.filter.as_ref()).is_some() {
            ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
        } else if let Some(ref filter) = select.filter {
            // Try to use an index if available
            if fetcher.supports_index_queries() && !collection.indexes.is_empty() {
                let estimates = estimate_select(fetcher, collection, select)
                    .await?
                    .map(|estimates| estimates.estimates)
                    .unwrap_or_else(IndexEstimates::default);
                if let Some(best_index) =
                    select_best_index_with_estimates(filter, &collection.indexes, &estimates)
                {
                    // Filtering, authorization, sorting and pagination run in the plan
                    // below; candidate reads cannot apply its offset or limit first.
                    if let Some(params) = filter_to_index_scan(
                        filter,
                        best_index,
                        select.order_by.as_ref(),
                        &collection.fields,
                        None,
                        0,
                    ) {
                        debug!(
                            collection = %select.collection_name,
                            index = %params.index_name,
                            "Using index for query"
                        );
                        // Get doc IDs from index
                        let scan_result = fetcher
                            .get_by_index_scan(&select.collection_name, &params)
                            .await?;
                        // Fetch the actual documents by ID
                        let result = fetcher
                            .get_by_ids(&select.collection_name, scan_result.doc_ids())
                            .await?;
                        ScanSource::Docs(documents_to_plan_docs(&result.into_docs(), &mapping)?)
                    } else {
                        // Filter doesn't translate to index scan, stream the collection
                        ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
                    }
                } else {
                    // No suitable index found, stream the collection
                    ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
                }
            } else {
                // Fetcher doesn't support index queries or no indexes, stream the collection
                ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
            }
        } else {
            ScanSource::Fetcher(Arc::new(FetcherWrapper::new(fetcher)))
        };

        // Build ACP filter config when the collection is policy-backed.
        let app_read = self.app_read_check(identity.clone(), collection);
        let acp_filter = collection.policy.as_ref().map(|policy| plan::AcpFilter {
            acp: self.acp.clone(),
            identity: Identity::from(identity),
            dac_bypass: self.context().dac_bypass(),
            strict: self.context().strict_access_reads(),
            policy_id: policy.id.clone(),
            resource_name: policy.resource_name.clone(),
            retry_inputs: self.retry_inputs.clone(),
            projection: self.acp_registration_projection.clone(),
        });

        // Build and execute the plan (ACP filter is inserted inside, after Select but before aggregates)
        let mut plan = plan::build_plan(
            select,
            source,
            mapping.clone(),
            collection,
            acp_filter,
            app_read,
            self.query_limits,
        )?;

        let outcome = async {
            self.init_query_plan(plan.as_mut()).await?;
            plan.start().await?;

            let mut results = crate::limits::ResultRows::new(self.context().result_memory_bytes());

            while plan.next().await? {
                let mut json =
                    plan::doc_to_json_with_refusals(plan.take_value(), &mapping, refusals)?;
                crate::document::fill(&mut json, fetcher, refusals).await;
                results.push(json)?;
            }

            Ok(results.into_rows())
        }
        .await;

        let results = plan_drive::close_after(plan.as_mut(), outcome).await?;

        Ok(JsonValue::Array(results))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_stream::DocStream;
    use crate::fetcher::{FetchByIdsResult, IndexScanResult};
    use crate::planner::index_selection::IndexScanParams;
    use crate::test_utils::MockFetcher;
    use async_trait::async_trait;
    use document::Document;
    use schema::{FieldDescription, FieldKind, IndexDescription, IndexedFieldDescription};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PointOnlyFetcher {
        inner: MockFetcher,
        reads: Arc<AtomicUsize>,
    }

    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    impl DocFetcher for PointOnlyFetcher {
        async fn get_all(&self, _: &str) -> Result<Vec<Document>> {
            panic!("unexpected full scan")
        }
        async fn stream_all_with_deleted(&self, _: &str, _: bool) -> Result<Box<dyn DocStream>> {
            panic!("unexpected stream")
        }
        async fn stream_by_doc_short_ids(
            &self,
            _: &str,
            _: &[u64],
            _: bool,
        ) -> Result<Box<dyn DocStream>> {
            panic!("unexpected short-ID scan")
        }
        async fn get_by_field_value(&self, _: &str, _: &str, _: &str) -> Result<Vec<Document>> {
            panic!("unexpected field lookup")
        }
        async fn get_by_ids(&self, collection: &str, ids: &[String]) -> Result<FetchByIdsResult> {
            assert_eq!(ids.len(), 1);
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.inner.get_by_ids(collection, ids).await
        }
        fn supports_index_queries(&self) -> bool {
            true
        }
        async fn get_by_index_scan(&self, _: &str, _: &IndexScanParams) -> Result<IndexScanResult> {
            panic!("exact ID used a scope index")
        }
        async fn estimate_index_scan(
            &self,
            _: &str,
            _: &IndexScanParams,
            _: u64,
        ) -> Result<Option<u64>> {
            panic!("exact ID estimated indexes")
        }
        async fn open_raw_collection_stream(
            &self,
            _: &str,
            _: &str,
            _: bool,
            _: bool,
            _: Option<usize>,
        ) -> Result<Option<Box<dyn crate::fetcher::RawDocStream>>> {
            panic!("exact ID opened a raw collection stream")
        }
        async fn open_raw_index_stream(
            &self,
            _: &str,
            _: &str,
            _: &IndexScanParams,
            _: bool,
            _: bool,
            _: Option<usize>,
        ) -> Result<Option<Box<dyn crate::fetcher::RawDocStream>>> {
            panic!("exact ID opened a raw index stream")
        }
    }

    const NOTE_ID: &str = "bae-47bd7c29-69cc-5b8a-856f-caaa93d9ace0";

    /// A runner over one `Note`, with an index on each of `indexed`, whose
    /// fetcher serves only point reads and counts them.
    fn point_only_runner(indexed: &[&str]) -> (QueryRunner, Arc<AtomicUsize>) {
        let inner = MockFetcher::new();
        inner.add_doc(
            "Note",
            crate::test_utils::doc_from_json(&format!(
                r#"{{"_docID":"{NOTE_ID}","owner":"shared","status":"open","meta":{{"k":"v"}}}}"#
            )),
        );
        let reads = Arc::new(AtomicUsize::new(0));
        let fetcher = PointOnlyFetcher {
            inner,
            reads: reads.clone(),
        };
        let mut collection = note_collection();
        for (id, field) in (1..).zip(indexed) {
            collection.indexes.push(IndexDescription {
                id,
                name: format!("{field}_idx"),
                unique: false,
                kind: None,
                auto_generated: false,
                fields: vec![IndexedFieldDescription {
                    name: (*field).into(),
                    descending: false,
                }],
            });
        }
        (QueryRunner::new(fetcher, vec![collection]), reads)
    }

    fn note_collection() -> CollectionVersion {
        CollectionVersion::new(
            "Note",
            "v1",
            "notes",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new(
                    "2",
                    "owner",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new(
                    "3",
                    "status",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("4", "meta", FieldKind::json(), schema::CType::Json),
            ],
        )
    }

    #[test]
    fn stored_json_depth_error_survives_projection_and_nested_alias_filters() {
        workers::block_on(async {
            let collection = note_collection();
            let mut doc = Document::from_json_str(
                &format!(r#"{{"_docID":"{NOTE_ID}","status":"open"}}"#),
                collection.clone(),
            )
            .unwrap();
            doc.set_unchecked(
                "meta".into(),
                document::NormalValue::UnrenderableJson(Arc::default()),
            );
            let fetcher = MockFetcher::new();
            fetcher.add_doc("Note", doc);
            let runner = QueryRunner::new(fetcher, vec![collection]);

            for query in [
                "{ Note { j: meta } }",
                "{ Note(filter: {_or: [{_alias: {j: {_neq: null}}}]}) { j: meta } }",
                "{ Note(filter: {_and: [{_alias: {j: {_neq: null}}}]}) { j: meta } }",
            ] {
                let response = runner.execute_query(query).await;
                assert!(response.has_errors());
                assert_eq!(
                    response.errors[0].message,
                    document::Error::StoredJsonTooDeep.to_string()
                );
            }

            let data = runner
                .execute_query(
                    r#"{ Note(filter: {_or: [{status: {_eq: "closed"}}]}) { j: meta } }"#,
                )
                .await;
            assert!(!data.has_errors(), "{:?}", data.errors);
            let data = data.data.unwrap();
            assert_eq!(data["Note"], serde_json::json!([]));
        })
        .unwrap()
    }

    #[test]
    fn empty_ids_do_not_open_a_deleted_stream() {
        workers::block_on(async {
            let (runner, reads) = point_only_runner(&[]);
            let data = runner
                .execute_query(&format!(
                    r#"{{
                        plain: Note(docID: [], showDeleted: true) {{ _docID }}
                        filtered: Note(docID: [], showDeleted: true, filter: {{_docID: {{_eq: "{NOTE_ID}"}}}}) {{ _docID }}
                    }}"#
                ))
                .await
                .unwrap();
            assert_eq!(data, serde_json::json!({"plain": [], "filtered": []}));
            assert_eq!(reads.load(Ordering::Relaxed), 0);
        })
        .unwrap()
    }

    #[test]
    fn ordinary_scoped_id_queries_seek_without_index_prefetch() {
        workers::block_on(async {
        let id = NOTE_ID;
        let (runner, reads) = point_only_runner(&["owner"]);
        let data = runner.execute_query(&format!(r#"{{
            matching: Note(filter: {{_docID: {{_eq: "{id}"}}, owner: {{_eq: "shared"}}}}) {{ _docID owner }}
            rejected: Note(filter: {{_docID: {{_eq: "{id}"}}, owner: {{_eq: "other"}}}}) {{ _docID }}
            missing: Note(filter: {{_docID: {{_eq: "missing"}}, owner: {{_eq: "shared"}}}}) {{ _docID }}
        }}"#)).await;
        assert!(!data.has_errors(), "{:?}", data.errors);
        let data = data.data.unwrap();
        assert_eq!(data["matching"][0]["_docID"], id);
        assert_eq!(data["rejected"], serde_json::json!([]));
        assert_eq!(data["missing"], serde_json::json!([]));
        assert_eq!(reads.load(Ordering::Relaxed), 3);
    })
    .unwrap()
    }

    /// Ordering by an indexed field routes through the planner, and two
    /// eligible indexes are the case where estimation would otherwise run.
    #[test]
    fn planner_scoped_id_queries_seek_without_index_estimates() {
        workers::block_on(async {
        let id = NOTE_ID;
        let (runner, reads) = point_only_runner(&["owner", "status"]);
        let data = runner.execute_query(&format!(r#"{{
            matching: Note(filter: {{_docID: {{_eq: "{id}"}}, owner: {{_eq: "shared"}}, status: {{_eq: "open"}}}}, order: {{owner: ASC}}) {{ _docID }}
            rejected: Note(filter: {{_docID: {{_eq: "{id}"}}, owner: {{_eq: "shared"}}, status: {{_eq: "closed"}}}}, order: {{owner: ASC}}) {{ _docID }}
        }}"#)).await;
        assert!(!data.has_errors(), "{:?}", data.errors);
        let data = data.data.unwrap();
        assert_eq!(data["matching"][0]["_docID"], id);
        assert_eq!(data["rejected"], serde_json::json!([]));
        assert_eq!(reads.load(Ordering::Relaxed), 2);
    })
    .unwrap()
    }

    #[test]
    fn compiled_queries_leave_exact_id_filters_on_the_point_read_path() {
        workers::block_on(async {
            let id = NOTE_ID;
            let (runner, reads) = point_only_runner(&["owner"]);
            let runner = runner.with_default_sagax().unwrap();
            let data = runner
                .execute_query(&format!(
                    r#"{{
                        eq_plain: Note(filter: {{_docID: {{_eq: "{id}"}}}}) {{ _docID owner }}
                        eq_limit: Note(filter: {{_docID: {{_eq: "{id}"}}}}, limit: 1) {{ _docID owner }}
                        eq_scoped: Note(filter: {{_docID: {{_eq: "{id}"}}, owner: {{_eq: "shared"}}}}) {{ _docID owner }}
                        eq_and: Note(filter: {{_and: [{{_docID: {{_eq: "{id}"}}}}, {{owner: {{_eq: "shared"}}}}]}}, limit: 1) {{ _docID owner }}
                        eq_count: COUNT(Note: {{filter: {{_docID: {{_eq: "{id}"}}}}}})
                    }}"#
                ))
                .await;
            assert!(!data.has_errors(), "{:?}", data.errors);
            let data = data.data.unwrap();
            assert_eq!(data["eq_plain"][0]["_docID"], id);
            assert_eq!(data["eq_limit"][0]["_docID"], id);
            assert_eq!(data["eq_scoped"][0]["_docID"], id);
            assert_eq!(data["eq_and"][0]["_docID"], id);
            assert_eq!(data["eq_count"], 1);
            assert_eq!(reads.load(Ordering::Relaxed), 5);
            assert_eq!(runner.sagax_runtime().unwrap().stats().answered, 0);
        })
        .unwrap()
    }

    #[test]
    fn planner_and_filters_with_nested_json_conjuncts_keep_point_read() {
        workers::block_on(async {
            let id = NOTE_ID;
            let (runner, reads) = point_only_runner(&["owner"]);
            let runner = runner.with_default_sagax().unwrap();
            let data = runner
                .execute_query(&format!(
                    r#"{{
                        matching: Note(filter: {{_and: [{{_docID: {{_eq: "{id}"}}}}, {{meta: {{k: {{_eq: "v"}}}}}}]}}) {{ _docID owner }}
                        rejected: Note(filter: {{_and: [{{_docID: {{_eq: "{id}"}}}}, {{meta: {{k: {{_eq: "other"}}}}}}]}}) {{ _docID }}
                        nested_and: Note(filter: {{_and: [{{_and: [{{_docID: {{_eq: "{id}"}}}}]}}, {{meta: {{k: {{_eq: "v"}}}}}}]}}) {{ _docID }}
                        count_match: COUNT(Note: {{filter: {{_and: [{{_docID: {{_eq: "{id}"}}}}, {{meta: {{k: {{_eq: "v"}}}}}}]}}}})
                        count_miss: COUNT(Note: {{filter: {{_and: [{{_docID: {{_eq: "{id}"}}}}, {{meta: {{k: {{_eq: "other"}}}}}}]}}}})
                    }}"#
                ))
                .await;
            assert!(!data.has_errors(), "{:?}", data.errors);
            let data = data.data.unwrap();
            assert_eq!(data["matching"][0]["_docID"], id);
            assert_eq!(data["rejected"], serde_json::json!([]));
            assert_eq!(data["nested_and"][0]["_docID"], id);
            assert_eq!(data["count_match"], 1);
            assert_eq!(data["count_miss"], 0);
            assert_eq!(reads.load(Ordering::Relaxed), 5);
            assert_eq!(runner.sagax_runtime().unwrap().stats().answered, 0);
        })
        .unwrap()
    }
}
