//! Documents read as candidates a caller has not decided on.

use document::Document;
use storage::corekv::Store;

use crate::collection::loader::get_collection_with_lazy_load_query;

use super::LensedDocFetcher;

impl<S> LensedDocFetcher<S>
where
    S: Store + 'static,
{
    /// The live documents under `doc_ids`, in that order, read as an
    /// unvalidated collection scan reads them: only each one's deletion
    /// marker and stored version are validated, never its fields. A write
    /// to a candidate the caller then drops conflicts with nothing here;
    /// the caller reads the ones it keeps again to decide on them.
    pub(super) async fn get_candidates_by_ids_impl(
        &self,
        collection_name: &str,
        doc_ids: &[String],
    ) -> query::error::Result<Vec<Document>> {
        let (collection, datastore, systemstore) =
            get_collection_with_lazy_load_query(&*self.shared_txn()?, collection_name).await?;
        let storage_error = |error: crate::error::Error| {
            query::error::QueryError::execution(format!("storage error: {error}"))
        };

        let mut docs = Vec::with_capacity(doc_ids.len());
        for id in doc_ids {
            let Ok(doc_id) = document::DocID::from_string(id) else {
                continue;
            };
            let Some((short_id, canonical)) = collection
                .resolve_doc_identity(&systemstore, &doc_id)
                .await
                .map_err(storage_error)?
            else {
                continue;
            };
            if let Some(mut doc) = collection
                .read_hint(&datastore, short_id)
                .await
                .map_err(storage_error)?
            {
                doc.set_id(canonical);
                docs.push(doc);
            }
        }

        let found = self
            .finish_by_ids(
                collection_name,
                &collection,
                &datastore,
                doc_ids.len(),
                docs,
                Vec::new(),
            )
            .await?;
        Ok(found.into_docs())
    }
}
