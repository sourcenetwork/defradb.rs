//! What follows a relationship change once it stands: the document-update
//! event a grant announces.

use storage::corekv::Store;

use crate::database::DB;

/// Announce the document's latest state so subscribers re-evaluate access.
///
/// Three surfaces treat an unpublishable event differently. Go
/// (`internal/db/db_dac.go:129-134`, calling `publishDocUpdateEvent` in
/// `internal/db/db.go`) makes a doc that is absent from the store a silent
/// no-op and propagates only genuine storage errors. The FFI propagates
/// both (`crates/entry-points/ffi/src/acp/dac.rs`). The node deliberately
/// warns on both and continues: the relationship is already persisted by
/// the time this runs and the event is only a best-effort notification, so
/// surfacing an error here would tell the caller the grant failed when it
/// did not.
pub(super) async fn publish_document_update<S>(database: &DB<S>, collection_id: &str, doc_id: &str)
where
    S: Store + 'static,
{
    let Some(bus) = database.event_bus() else {
        return;
    };
    match crate::block::reader::read_latest_composite_block(database, doc_id).await {
        Ok(result) => bus.publish(events::Message::update(events::Update::new(
            doc_id.to_string(),
            result.cid,
            collection_id.to_string(),
            result.block,
            false,
            false,
        ))),
        Err(error) => tracing::warn!(
            doc_id,
            %error,
            "failed to publish document update after DAC grant"
        ),
    }
}
