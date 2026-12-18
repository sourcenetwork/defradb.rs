use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};

use crate::{Error, Result};
use cid::Cid;
use datastore::NamespaceView;
use defra_core::Block;

async fn remove_owner(systemstore: &NamespaceView, cid: &Cid, doc_id: &str) -> Result<bool> {
    let cid = cid.to_string();
    crate::docid::map::delete_block_doc_id_mapping(systemstore, &cid, doc_id).await?;
    Ok(!crate::docid::map::block_has_owners(systemstore, &cid).await?)
}

pub(crate) async fn load_block(blockstore: &NamespaceView, cid: &Cid) -> Result<Option<Block>> {
    let Some(bytes) = blockstore.get(&cid.to_bytes()).await.map_err(Error::from)? else {
        return Ok(None);
    };
    Ok(Block::from_dag_cbor(&bytes).ok())
}

async fn remove_leaf_owner(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    cid: &Cid,
    doc_id: &str,
    can_delete: bool,
    retained: &RapidHashSet<Cid>,
) -> Result<()> {
    let block = load_block(blockstore, cid).await?;
    let unowned = remove_owner(systemstore, cid, doc_id).await?;
    if let Some(block) = block {
        if let Some(encryption_cid) = block
            .encryption
            .filter(|encryption_cid| !retained.contains(encryption_cid))
        {
            let encryption_unowned = remove_owner(systemstore, &encryption_cid, doc_id).await?;
            if can_delete && unowned && encryption_unowned {
                blockstore
                    .delete(&encryption_cid.to_bytes())
                    .await
                    .map_err(Error::from)?;
            }
        }
        if can_delete && unowned {
            if let Some(signature_cid) = block.signature {
                blockstore
                    .delete(&signature_cid.to_bytes())
                    .await
                    .map_err(Error::from)?;
            }
        }
    }
    if can_delete && unowned {
        blockstore
            .delete(&cid.to_bytes())
            .await
            .map_err(Error::from)?;
    }
    Ok(())
}

async fn remove_encryption_owner(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    encryption_cid: &Cid,
    doc_id: &str,
    can_delete: bool,
) -> Result<()> {
    let unowned = remove_owner(systemstore, encryption_cid, doc_id).await?;
    if can_delete && unowned {
        blockstore
            .delete(&encryption_cid.to_bytes())
            .await
            .map_err(Error::from)?;
    }
    Ok(())
}

/// Remove one document's ownership of a field block a commit no longer links,
/// and delete it, its signature and its encryption block when no document
/// owns them any more. Blocks in `retained` keep their encryption block.
pub async fn delete_owned_block(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    cid: &Cid,
    doc_id: &str,
    retained: &RapidHashSet<Cid>,
) -> Result<()> {
    remove_leaf_owner(blockstore, systemstore, cid, doc_id, true, retained).await
}

/// The blocks `commits` still need: the commits, the field blocks they link
/// and the encryption blocks either references.
pub async fn referenced_blocks(
    blockstore: &NamespaceView,
    commits: impl IntoIterator<Item = Cid>,
) -> Result<RapidHashSet<Cid>> {
    let mut stack: Vec<Cid> = commits.into_iter().collect();
    let mut referenced = RapidHashSet::new();
    while let Some(cid) = stack.pop() {
        if !referenced.insert(cid) {
            continue;
        }
        let Some(block) = load_block(blockstore, &cid).await? else {
            continue;
        };
        referenced.extend(block.encryption);
        stack.extend(block.links.iter().flatten().map(|link| link.link));
    }
    Ok(referenced)
}

/// Remove one document's ownership of a commit and its direct field blocks.
/// History parents are deliberately retained; the caller chooses which
/// commits to prune. Blocks in `retained` are still referenced by the
/// document's remaining commits, so they keep their owner and their bytes.
/// Encryption blocks are inherited across commits while ownership is recorded
/// once per document, so a pruned commit cannot tell on its own whether
/// another commit still links its encryption block.
pub async fn delete_owned_commit(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    cid: &Cid,
    doc_id: &str,
    retained: &RapidHashSet<Cid>,
) -> Result<()> {
    let block = load_block(blockstore, cid).await?;
    let unowned = remove_owner(systemstore, cid, doc_id).await?;

    if let Some(block) = block {
        if let Some(links) = block.links {
            for link in links.iter().filter(|link| !retained.contains(&link.link)) {
                remove_leaf_owner(
                    blockstore,
                    systemstore,
                    &link.link,
                    doc_id,
                    unowned,
                    retained,
                )
                .await?;
            }
        }
        if let Some(encryption_cid) = block
            .encryption
            .filter(|encryption_cid| !retained.contains(encryption_cid))
        {
            remove_encryption_owner(blockstore, systemstore, &encryption_cid, doc_id, unowned)
                .await?;
        }
        if unowned {
            if let Some(signature_cid) = block.signature {
                blockstore
                    .delete(&signature_cid.to_bytes())
                    .await
                    .map_err(Error::from)?;
            }
        }
    }
    if unowned {
        blockstore
            .delete(&cid.to_bytes())
            .await
            .map_err(Error::from)?;
    }
    Ok(())
}

/// Remove one document's ownership from every block reachable from `roots`.
/// Shared blocks and everything they still reference remain intact.
pub async fn delete_owned_dag(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    roots: &[Cid],
    doc_id: &str,
) -> Result<()> {
    delete_owned_dag_for_owners(blockstore, systemstore, roots, &[doc_id.to_owned()]).await
}

/// Remove several aliases' ownership from every block reachable from `roots`.
/// Shared blocks and everything they still reference remain intact.
pub async fn delete_owned_dag_for_owners(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    roots: &[Cid],
    doc_ids: &[String],
) -> Result<()> {
    delete_owned_dags(blockstore, systemstore, &[(roots, doc_ids)]).await
}

/// Remove each document's ownership from every block reachable from its
/// roots; `documents` pairs a document's roots with its aliases. Shared
/// blocks and everything they still reference remain intact. Whether a block
/// is still owned is decided by a validated scan, so an owner edge a
/// concurrent merge commits first aborts the attempt instead of losing the
/// block. The scan runs once per block after every edge is gone, since
/// documents written together share most of their field blocks.
pub async fn delete_owned_dags(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    documents: &[(&[Cid], &[String])],
) -> Result<()> {
    let mut walk = DagWalk::default();
    let mut reached = Vec::with_capacity(documents.len());
    for (roots, doc_ids) in documents {
        let cids = walk.extend(blockstore, roots).await?;
        for cid in &cids {
            drop_owners(systemstore, cid, doc_ids).await?;
        }
        reached.push(cids);
    }

    let mut retained = RapidHashSet::new();
    for cid in &walk.visited {
        if crate::docid::map::block_has_owners(systemstore, &cid.to_string()).await? {
            retained.insert(*cid);
        }
    }
    let mut stack: Vec<Cid> = retained.iter().copied().collect();
    while let Some(cid) = stack.pop() {
        for child in walk.edges.get(&cid).into_iter().flatten() {
            if retained.insert(*child) {
                stack.push(*child);
            }
        }
    }

    for ((_, doc_ids), cids) in documents.iter().zip(&reached) {
        for cid in cids.difference(&retained) {
            if let Some(signature_cid) = walk.signatures.get(cid) {
                drop_owners(systemstore, signature_cid, doc_ids).await?;
            }
        }
    }
    for cid in walk.visited.difference(&retained) {
        for doomed in walk.signatures.get(cid).into_iter().chain([cid]) {
            blockstore
                .delete(&doomed.to_bytes())
                .await
                .map_err(Error::from)?;
        }
    }
    Ok(())
}

/// Remove several aliases' ownership from every block reachable from `roots`
/// and from their signature blocks, keeping every block. A purge in a
/// branchable collection keeps the history the collection DAG links, and
/// leaves no owner edge naming a document that is gone.
pub async fn drop_dag_owners(
    blockstore: &NamespaceView,
    systemstore: &NamespaceView,
    roots: &[Cid],
    doc_ids: &[String],
) -> Result<()> {
    let mut walk = DagWalk::default();
    walk.extend(blockstore, roots).await?;
    for cid in walk.visited.iter().chain(walk.signatures.values()) {
        drop_owners(systemstore, cid, doc_ids).await?;
    }
    Ok(())
}

async fn drop_owners(systemstore: &NamespaceView, cid: &Cid, doc_ids: &[String]) -> Result<()> {
    let key = cid.to_string();
    for doc_id in doc_ids {
        crate::docid::map::delete_block_doc_id_mapping(systemstore, &key, doc_id).await?;
    }
    Ok(())
}

/// The blocks reachable from some roots, with each one's links and
/// signature block.
#[derive(Default)]
struct DagWalk {
    visited: RapidHashSet<Cid>,
    edges: RapidHashMap<Cid, Vec<Cid>>,
    signatures: RapidHashMap<Cid, Cid>,
}

impl DagWalk {
    /// Add the blocks reachable from `roots`, loading only those no earlier
    /// call reached, and return every block these roots reach.
    async fn extend(
        &mut self,
        blockstore: &NamespaceView,
        roots: &[Cid],
    ) -> Result<RapidHashSet<Cid>> {
        let mut stack = roots.to_vec();
        let mut reached = RapidHashSet::new();
        while let Some(cid) = stack.pop() {
            if !reached.insert(cid) {
                continue;
            }
            if self.visited.insert(cid) {
                self.load(blockstore, cid).await?;
            }
            stack.extend(self.edges.get(&cid).into_iter().flatten().copied());
        }
        Ok(reached)
    }

    async fn load(&mut self, blockstore: &NamespaceView, cid: Cid) -> Result<()> {
        let Some(block) = load_block(blockstore, &cid).await? else {
            return Ok(());
        };
        let mut children = block.all_links();
        children.extend(block.encryption);
        if let Some(signature_cid) = block.signature {
            self.signatures.insert(cid, signature_cid);
        }
        self.edges.insert(cid, children);
        Ok(())
    }
}
