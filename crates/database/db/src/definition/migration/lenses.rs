//! Storing and listing standalone lenses, outside any explicit transaction.

use std::sync::Arc;

use lens::{LensConfig, LensModule, TransformId};
use rapidhash::RapidHashMap;

use crate::error::Result;

impl crate::database::DB {
    /// Store `config` as a standalone lens for `context`'s caller, Go's
    /// `AddLens`: its content ID, the same for the same lens.
    pub async fn add_lens_as(
        self: &Arc<Self>,
        context: &defra_core::RequestContext,
        config: LensConfig,
    ) -> Result<TransformId> {
        self.check_node_access_as(context, acp::nac::NodePermission::LensCreate)
            .await?;
        let lens = Arc::new(self.prepare_lens(config).await?);
        let (db, context, staged) = (Arc::clone(self), context.clone(), Arc::clone(&lens));
        self.ready_to_begin().await?;
        self.transact_db(move |txn| {
            let (db, context, lens) = (Arc::clone(&db), context.clone(), Arc::clone(&staged));
            Box::pin(async move {
                db.check_node_access_in_txn(
                    &context,
                    txn.acpstore()?,
                    acp::nac::NodePermission::LensCreate,
                )
                .await?;
                lens.write(&txn.blockstore()?, &txn.systemstore()?).await
            })
        })
        .await?;
        self.lens_committed(&lens).await;
        Ok(lens.id.clone())
    }

    /// Every stored lens by content ID for `context`'s caller, Go's
    /// `ListLenses`.
    pub async fn list_lenses_as(
        &self,
        context: &defra_core::RequestContext,
    ) -> Result<RapidHashMap<String, Vec<LensModule>>> {
        self.check_node_access_as(context, acp::nac::NodePermission::LensList)
            .await?;
        Ok(self.lens_store().list().await?)
    }
}
