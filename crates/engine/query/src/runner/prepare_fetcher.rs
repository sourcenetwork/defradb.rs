use std::ops::Deref;

use async_trait::async_trait;
use document::Document;
use storage::corekv::MaybeSendSync;

use crate::error::{QueryError, Result};
use crate::fetcher::{BlobSource, DocFetcher, FetchByIdsResult, IndexScanResult};
use crate::planner::index_selection::IndexScanParams;

/// Storage seen through what earlier statements of a preparation staged.
/// `B` holds the storage fetcher: borrowed, or owned once scoped to the
/// function fields a request references.
pub(super) struct PreparationFetcher<'a, B = &'a dyn DocFetcher> {
    pub base: B,
    pub documents: &'a [(String, String, Option<Document>)],
}

impl<'a, B> PreparationFetcher<'a, B>
where
    B: Deref<Target = dyn DocFetcher + 'a>,
{
    fn base(&self) -> &dyn DocFetcher {
        &*self.base
    }

    /// Whether an earlier statement staged a document of `collection`, which
    /// a stream from storage would not see. Without one, storage is exact.
    fn shadows(&self, collection: &str) -> bool {
        self.documents.iter().any(|(name, _, _)| name == collection)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<'a, B> DocFetcher for PreparationFetcher<'a, B>
where
    B: Deref<Target = dyn DocFetcher + 'a> + MaybeSendSync,
{
    fn computing<'s>(
        &'s self,
        fields: &crate::function_fields::FunctionFields,
    ) -> Option<Box<dyn DocFetcher + 's>> {
        let base = self.base().computing(fields)?;
        Some(Box::new(PreparationFetcher {
            base,
            documents: self.documents,
        }))
    }

    async fn compute_function_fields(
        &self,
        collection_name: &str,
        document: Document,
    ) -> Result<Document> {
        self.base()
            .compute_function_fields(collection_name, document)
            .await
    }

    async fn blob_bytes(&self, source: BlobSource, offset: u64, len: u64) -> Result<Vec<u8>> {
        self.base().blob_bytes(source, offset, len).await
    }

    async fn get_all(&self, collection: &str) -> Result<Vec<Document>> {
        let mut docs = self.base().get_all(collection).await?;
        for (name, id, projected) in self.documents {
            if name != collection {
                continue;
            }
            docs.retain(|doc| doc.id().is_none_or(|doc_id| doc_id.to_string() != *id));
            if let Some(projected) = projected {
                docs.push(
                    self.base()
                        .compute_function_fields(collection, projected.clone())
                        .await?,
                );
            }
        }
        Ok(docs)
    }

    async fn get_by_ids(&self, collection: &str, ids: &[String]) -> Result<FetchByIdsResult> {
        let mut found = Vec::new();
        let mut missing = Vec::new();
        for id in ids {
            if let Some((_, _, doc)) = self
                .documents
                .iter()
                .rev()
                .find(|(name, projected_id, _)| name == collection && projected_id == id)
            {
                if let Some(doc) = doc {
                    found.push(
                        self.base()
                            .compute_function_fields(collection, doc.clone())
                            .await?,
                    );
                } else {
                    missing.push(id.clone());
                }
            } else {
                let result = self
                    .base()
                    .get_by_ids(collection, std::slice::from_ref(id))
                    .await?;
                missing.extend_from_slice(result.missing_ids());
                found.extend(result.into_docs());
            }
        }
        Ok(FetchByIdsResult::partial(found, missing))
    }

    async fn get_by_ids_projected(
        &self,
        collection: &str,
        ids: &[String],
        fields: &rapidhash::RapidHashSet<String>,
    ) -> Result<Option<FetchByIdsResult>> {
        // Projected storage reads cannot include changes staged by an earlier
        // statement in this preparation overlay. Let the caller use its full
        // fallback whenever any requested ID is shadowed here.
        if ids.iter().any(|id| {
            self.documents
                .iter()
                .any(|(name, projected_id, _)| name == collection && projected_id == id)
        }) {
            return Ok(None);
        }
        self.base()
            .get_by_ids_projected(collection, ids, fields)
            .await
    }

    /// Storage does not hold the documents an earlier statement staged
    /// here, so a shadowed collection has no candidate read.
    async fn get_candidates_by_ids(
        &self,
        collection: &str,
        ids: &[String],
    ) -> Result<Option<Vec<Document>>> {
        if self.shadows(collection) {
            return Ok(None);
        }
        self.base.get_candidates_by_ids(collection, ids).await
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection: &str,
        ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        if !self.shadows(collection) {
            return self
                .base()
                .stream_by_doc_short_ids(collection, ids, show_deleted)
                .await;
        }
        Err(QueryError::execution(
            "key preparation does not stream documents",
        ))
    }

    fn set_scans_validated(&self, validated: bool) {
        self.base().set_scans_validated(validated);
    }

    fn scans_validated(&self) -> bool {
        self.base().scans_validated()
    }

    fn supports_index_queries(&self) -> bool {
        self.base.supports_index_queries()
    }

    /// An index in storage does not hold the documents an earlier statement
    /// staged here, so it owes them: the caller scans instead.
    async fn get_by_index_scan(
        &self,
        collection: &str,
        params: &IndexScanParams,
    ) -> Result<IndexScanResult> {
        if self.shadows(collection) {
            return Err(QueryError::IndexOwed(collection.to_owned()));
        }
        self.base.get_by_index_scan(collection, params).await
    }

    async fn stream_all_with_deleted(
        &self,
        collection: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn crate::doc_stream::DocStream>> {
        if !self.shadows(collection) {
            return self
                .base()
                .stream_all_with_deleted(collection, show_deleted)
                .await;
        }
        Err(QueryError::execution(
            "key preparation does not stream documents",
        ))
    }

    async fn get_by_field_value(
        &self,
        collection: &str,
        field: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        if !self.shadows(collection) {
            return self
                .base()
                .get_by_field_value(collection, field, value)
                .await;
        }
        Err(QueryError::execution(
            "key preparation does not resolve relations",
        ))
    }

    async fn view_runs_live(&self, collection_id: u32) -> Result<bool> {
        self.base.view_runs_live(collection_id).await
    }

    async fn open_view_cache_stream(
        &self,
        collection_id: u32,
    ) -> Result<Option<Box<dyn crate::fetcher::ViewCacheStream>>> {
        self.base.open_view_cache_stream(collection_id).await
    }
}
