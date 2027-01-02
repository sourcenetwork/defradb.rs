use super::*;

/// The last local definition leaves neither history heads nor publication
/// guards. Ownership is validated by cleanup in the same transaction.
pub(super) async fn clear_local_history(
    headstore: &NamespaceView,
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    version: &schema::CollectionVersion,
) -> Result<()> {
    let short_id = version.resolved_root_id();
    let roots = crate::block::heads::live_collection_heads(headstore, short_id)
        .await?
        .live;
    crate::block::cleanup::deny_dag(blockstore, systemstore, &roots).await?;
    crate::block::cleanup::delete_unowned_dag(blockstore, systemstore, &roots).await?;
    headstore
        .delete(&storage::keys::HeadstoreColSetKey::new(short_id).bytes())
        .await?;
    delete_prefix(
        headstore,
        storage::keys::HeadstoreColPublishedKey::collection_prefix(short_id),
    )
    .await?;
    Ok(())
}
