use super::*;

/// The last local definition leaves neither history heads nor publication
/// guards. Ownership is validated by cleanup in the same transaction.
pub(super) async fn clear_local_history(
    txn: &DbTxn,
    version: &schema::CollectionVersion,
) -> Result<()> {
    let headstore = txn.headstore()?;
    let short_id = version.resolved_root_id();
    let roots = crate::block::heads::live_collection_heads(&headstore, short_id)
        .await?
        .live;
    crate::block::cleanup::deny_dag(&txn.blockstore()?, &txn.systemstore()?, &roots).await?;
    crate::block::cleanup::delete_unowned_dag(&txn.blockstore()?, &txn.systemstore()?, &roots)
        .await?;
    headstore
        .delete(&storage::keys::HeadstoreColSetKey::new(short_id).bytes())
        .await?;
    delete_prefix(
        &headstore,
        storage::keys::HeadstoreColPublishedKey::collection_prefix(short_id),
    )
    .await?;
    Ok(())
}
