//! Purging documents by DocID, in the caller's transaction when the request
//! carries one.

use super::*;

impl DbTransactionRegistry {
    /// [`DB::purge_by_doc_ids_as`], run in the transaction `context` carries
    /// when it carries one: nothing is removed until that transaction
    /// commits, and nothing at all if it is discarded. The node permission is
    /// read in that transaction, and a definition change that commits first
    /// conflicts with it, as with any other write there.
    pub async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> Result<usize> {
        let Some(id) = context.txn() else {
            return self.db.purge_by_doc_ids_as(context, name, doc_ids).await;
        };
        let db = self.db.clone();
        let acting = context.clone();
        let name = name.to_owned();
        let doc_ids = doc_ids.to_vec();
        self.in_txn(context, &id.to_string(), move |owned| {
            Box::pin(async move {
                let txn = owned.alone()?;
                let collection = txn.get_collection(&name).await?;
                db.check_collection_or_node_access_in_txn(
                    &acting,
                    txn.acpstore()?,
                    collection.as_ref().map(|col| col.collection_id()),
                    acp::nac::NodePermission::CollectionTruncate,
                )
                .await?;
                let collection =
                    collection.ok_or_else(|| Error::CollectionNotFound(name.clone()))?;
                txn.validate_collection_for_write(&collection).await?;
                // A failure part way leaves none of the documents purged.
                owned.begin_operation_statement()?;
                let txn = owned.alone()?;
                let purged = db
                    .purge_documents(
                        txn,
                        &collection,
                        &doc_ids,
                        crate::collection::ops::purge::AcpObjects::Release,
                    )
                    .await;
                finish_statement(owned, purged)
            })
        })
        .await
    }
}
