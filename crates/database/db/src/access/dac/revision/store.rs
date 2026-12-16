use cid::Cid;
use datastore::NamespaceView;
use rapidhash::{HashMapExt as _, RapidHashMap};
use relationship_log::Chain;
use storage::corekv::IterOptions;

use super::{keys, PolicyChain, PolicyRevision};
use crate::{Error, Result};

/// The revision `cid`, from the blockstore.
async fn load_revision(blockstore: &NamespaceView, cid: &Cid) -> Result<Option<PolicyRevision>> {
    let Some(bytes) = blockstore.get(&cid.to_bytes()).await.map_err(Error::from)? else {
        return Ok(None);
    };
    PolicyRevision::decode(&bytes)
        .map(Some)
        .map_err(|e| Error::Other(format!("policy revision {cid}: {e}")))
}

/// Store `revision` of `policy_id`, encoded as `bytes` with CID `cid`: a
/// content-addressed block and a blind put of its index entry. Neither can
/// conflict; a second follower of one revision is a fork, which is kept.
pub(crate) async fn put_revision(
    systemstore: &NamespaceView,
    blockstore: &NamespaceView,
    policy_id: &str,
    cid: &Cid,
    bytes: &[u8],
) -> Result<()> {
    blockstore
        .set(&cid.to_bytes(), bytes)
        .await
        .map_err(Error::from)?;
    systemstore
        .set(&keys::revision(policy_id, cid), cid.to_string().as_bytes())
        .await
        .map_err(Error::from)?;
    systemstore
        .set(&keys::policy(policy_id), policy_id.as_bytes())
        .await
        .map_err(Error::from)
}

/// Whether the node holds a genesis of `policy_id`, read without
/// validation: a policy is never removed.
pub(crate) async fn holds_policy(systemstore: &NamespaceView, policy_id: &str) -> Result<bool> {
    Ok(systemstore
        .get_parts(&keys::policy(policy_id), &[])
        .await
        .map_err(Error::from)?
        .is_some())
}

/// The ID of every policy the node holds a genesis of, read without
/// validation: a policy is never removed.
pub(crate) async fn held_policies(systemstore: &NamespaceView) -> Result<Vec<String>> {
    let options = IterOptions::new()
        .with_prefix(keys::policies())
        .with_validation(false);
    let mut iter = systemstore.iterator(options).await.map_err(Error::from)?;
    let mut ids = Vec::new();
    while let Some(entry) = iter.next().await.map_err(Error::from)? {
        ids.push(String::from_utf8_lossy(&entry.value).into_owned());
    }
    Ok(ids)
}

/// Every revision of `policy_id` the node holds, settled by the fork rule;
/// `None` when it holds no genesis of it. Revisions never change and a fork
/// is kept, so this reads without validation: no write can make it wrong.
pub(crate) async fn held_chain(
    systemstore: &NamespaceView,
    blockstore: &NamespaceView,
    policy_id: &str,
) -> Result<Option<PolicyChain>> {
    let options = IterOptions::new()
        .with_prefix(keys::revisions(policy_id))
        .with_validation(false);
    let mut iter = systemstore.iterator(options).await.map_err(Error::from)?;
    let mut revisions = RapidHashMap::new();
    while let Some(entry) = iter.next().await.map_err(Error::from)? {
        let text = String::from_utf8_lossy(&entry.value).into_owned();
        let cid: Cid = text.parse().map_err(|e| {
            Error::Other(format!("policy {policy_id}: revision index '{text}': {e}"))
        })?;
        if let Some(revision) = load_revision(blockstore, &cid).await? {
            revisions.insert(cid, revision);
        }
    }
    drop(iter);
    let Some(genesis) = revisions
        .iter()
        .filter(|(_, revision)| revision.body.follows.is_none())
        .map(|(cid, _)| *cid)
        .min()
    else {
        return Ok(None);
    };
    let chain = Chain::settle(
        &genesis,
        revisions
            .iter()
            .map(|(cid, revision)| (*cid, revision.body.follows)),
    );
    Ok(Some(PolicyChain {
        policy_id: policy_id.to_owned(),
        genesis,
        chain,
        revisions,
    }))
}
