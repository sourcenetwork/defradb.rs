//! Commits fetcher for _commits system collection queries.
//!
//! This module provides fetching of commit history from the headstore and blockstore.
//! Commits are the CRDT blocks that make up document version history.

mod conversion;
mod delta;

use cid::Cid;
use document::CommitRow;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use std::str::FromStr;
use storage::corekv::{IterOptions, Store};
use storage::keys::HeadstorePriorityKey;

use crate::error::{Error, Result};
use crate::txn::{DbTxn, LentTxn};

/// Blocks a commit walk loads between yields to the other tasks on its core.
const TRAVERSE_YIELD_BLOCKS: u32 = 256;

/// A commit walked with at least this much depth left was walked to the
/// bottom of its history, since no history is 2^62 commits deep: walking it
/// again with more depth cannot reach anything new. `depth: -1` parses to
/// `u64::MAX`, so every commit its walk reaches has at least this left.
const UNLIMITED_DEPTH: u64 = 1 << 62;

/// Options for commits queries
#[derive(Debug, Clone, Default)]
pub struct CommitsQueryOptions {
    /// Filter by document ID
    pub doc_id: Option<String>,
    /// Filter by specific CID
    pub cid: Option<String>,
    /// Maximum depth to traverse (None = unlimited)
    pub depth: Option<u64>,
    /// Inclusive minimum commit height for indexed range scans
    pub height_start: Option<u64>,
    /// Exclusive maximum commit height for indexed range scans
    pub height_end: Option<u64>,
    /// Filter by field name
    pub field_name: Option<String>,
    /// Keep the blocks of a document under a document policy that do not
    /// count, each marked `void`, instead of leaving them out.
    pub show_void: bool,
}

/// Fetcher for commit history from the merkle DAG
pub struct CommitsFetcher<S>
where
    S: Store,
{
    /// The transaction it reads; a detached fetcher has none and only orders
    /// commits it is given.
    txn: Option<LentTxn<S>>,
}

impl<S> CommitsFetcher<S>
where
    S: Store,
{
    /// Create a new commits fetcher with a shared transaction
    pub fn new(txn: LentTxn<S>) -> Self {
        Self { txn: Some(txn) }
    }

    /// A fetcher with no transaction, for ordering commits it is given.
    pub fn detached() -> Self {
        Self { txn: None }
    }

    /// Fetch all commits matching the given options. A block of a document
    /// under a document policy that does not count is left out, since it is
    /// not part of the document; with `show_void` it is kept, and every row
    /// says whether it is void.
    pub async fn fetch_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<CommitRow>> {
        let rows = self.fetch_all_commits(options).await?;
        let txn = self.txn.as_deref().ok_or(Error::TxnNotActive)?;
        let systemstore = txn.systemstore()?;
        let mut kept = Vec::with_capacity(rows.len());
        for row in rows {
            let doc = match (row.id(), row.get("docID")) {
                (Some(id), _) => Some(id.to_string()),
                (None, Some(document::NormalValue::String(id))) => Some(id.clone()),
                _ => None,
            };
            let void = match (doc, row.get("cid")) {
                (Some(doc), Some(document::NormalValue::String(cid))) => match cid.parse() {
                    Ok(cid) => crate::access::documents::is_void(&systemstore, &doc, &cid)
                        .await
                        .map_err(|e| Error::Other(e.to_string()))?,
                    Err(_) => false,
                },
                _ => false,
            };
            if void && !options.show_void {
                continue;
            }
            let mut row = row;
            if options.show_void {
                row.set("void", void);
            }
            kept.push(row);
        }
        Ok(kept)
    }

    async fn fetch_all_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<CommitRow>> {
        let txn = self.txn.as_deref().ok_or(Error::TxnNotActive)?;

        if let Some(ref cid_str) = options.cid {
            return self.fetch_commit_by_cid(txn, cid_str, options).await;
        }

        if options.doc_id.is_some()
            && options.depth.is_none()
            && (options.height_start.is_some() || options.height_end.is_some())
        {
            return self.fetch_commits_by_height_range(txn, options).await;
        }

        self.fetch_commits_from_heads(txn, options).await
    }

    /// Fetch a single commit by its CID
    async fn fetch_commit_by_cid(
        &self,
        txn: &DbTxn<S>,
        cid_str: &str,
        options: &CommitsQueryOptions,
    ) -> Result<Vec<CommitRow>> {
        tracing::debug!(cid = %cid_str, "Fetching commit by CID");
        let cid = Cid::from_str(cid_str).map_err(|e| {
            tracing::error!(cid = %cid_str, error = %e, "Invalid CID format");
            if Self::looks_like_cidv1(cid_str) {
                Error::Serialization("cid either does not exist or belong to document".to_string())
            } else {
                Error::Serialization("invalid cid: selected encoding not supported".to_string())
            }
        })?;

        let block = self.load_block(txn, &cid).await?;
        let owners = self.get_doc_ids(txn, &cid, &block).await?;
        let canonical_expected = match options.doc_id.as_deref() {
            Some(doc_id) => Some(self.canonical_doc_id(txn, doc_id).await?),
            None => None,
        };
        let selected_owners: Vec<Option<String>> = match (&canonical_expected, owners) {
            (Some(expected), Some(owners)) if owners.iter().any(|owner| owner == expected) => {
                vec![Some(expected.clone())]
            }
            (Some(_), _) => {
                return Err(Error::Serialization(
                    "cid either does not exist or belong to document".to_string(),
                ));
            }
            (None, Some(owners)) if !owners.is_empty() => owners.into_iter().map(Some).collect(),
            (None, Some(_)) => vec![None],
            (None, None) => {
                return Err(Error::Serialization(
                    "cid either does not exist or belong to document".to_string(),
                ));
            }
        };

        let mut commits = Vec::new();
        for owner in selected_owners {
            commits.extend(
                self.block_to_commit_docs(txn, &cid, &block, owner.as_deref(), None)
                    .await?,
            );
            if let Some(depth) = options.depth {
                if depth > 0 {
                    let below = self
                        .traverse_depth(txn, cid, &block, depth - 1, options, owner.as_deref())
                        .await?;
                    commits.extend(below);
                }
            }
        }

        Ok(commits)
    }

    /// Fetch commits starting from all heads
    async fn fetch_commits_from_heads(
        &self,
        txn: &DbTxn<S>,
        options: &CommitsQueryOptions,
    ) -> Result<Vec<CommitRow>> {
        let head_cids = self.get_head_cids(txn, options).await?;

        let mut commits = Vec::new();
        let mut visited: RapidHashSet<(Cid, Option<String>)> = RapidHashSet::new();

        for (cid, doc_id) in head_cids {
            if visited.contains(&(cid, doc_id.clone())) {
                continue;
            }

            let mut stack: Vec<(Cid, u64, Option<String>)> = Vec::new();
            stack.push((cid, 0, doc_id));

            while let Some((current_cid, current_depth, doc_id)) = stack.pop() {
                if !visited.insert((current_cid, doc_id.clone())) {
                    continue;
                }

                let block = match self.load_block(txn, &current_cid).await {
                    Ok(b) => b,
                    Err(_) => continue,
                };

                let docs = self
                    .block_to_commit_docs(
                        txn,
                        &current_cid,
                        &block,
                        doc_id.as_deref(),
                        options.field_name.as_deref(),
                    )
                    .await?;
                // A block the field filter drops still leads to ones it keeps.
                commits.extend(docs);

                let should_traverse = match options.depth {
                    None => true,
                    Some(max_depth) => current_depth + 1 < max_depth,
                };

                if should_traverse {
                    if let Some(ref heads) = block.heads {
                        for head_cid in heads {
                            stack.push((*head_cid, current_depth + 1, doc_id.clone()));
                        }
                    }
                }
            }
        }

        self.sort_commits_go_order(&mut commits);

        Ok(commits)
    }

    /// Fetch commits through the secondary `(doc_id, priority) -> cid` index.
    async fn fetch_commits_by_height_range(
        &self,
        txn: &DbTxn<S>,
        options: &CommitsQueryOptions,
    ) -> Result<Vec<CommitRow>> {
        let doc_id = options.doc_id.as_ref().ok_or_else(|| {
            Error::Serialization("doc_id is required for height range scans".to_string())
        })?;
        let headstore = txn.headstore()?;
        let systemstore = txn.systemstore()?;

        let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
            return Ok(Vec::new());
        };
        let doc_short_id = doc_ref.doc_short_id;
        let canonical_doc_id = crate::docid::map::get_doc_id(&systemstore, doc_short_id)
            .await?
            .ok_or_else(|| {
                Error::InvalidDocument(format!(
                    "document short ID {doc_short_id} has no canonical DocID"
                ))
            })?;

        let prefix = HeadstorePriorityKey::document_prefix(doc_short_id);
        let start =
            HeadstorePriorityKey::priority_prefix(doc_short_id, options.height_start.unwrap_or(0));

        let mut opts = IterOptions::new().with_prefix(prefix).with_start(start);
        if let Some(end) = options.height_end {
            opts = opts.with_end(HeadstorePriorityKey::priority_prefix(doc_short_id, end));
        }

        let cid_offset = HeadstorePriorityKey::cid_offset(doc_short_id);
        let mut iter = headstore.iterator(opts).await.map_err(Error::from)?;
        let mut commits = Vec::new();
        let mut visited = RapidHashSet::new();

        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            let Some(cid_bytes) = pair.key.get(cid_offset..) else {
                continue;
            };
            let Ok(cid) = Cid::try_from(cid_bytes) else {
                continue;
            };
            if !visited.insert(cid) {
                continue;
            }

            let block = match self.load_block(txn, &cid).await {
                Ok(block) => block,
                Err(_) => continue,
            };

            commits.extend(
                self.block_to_commit_docs(
                    txn,
                    &cid,
                    &block,
                    Some(&canonical_doc_id),
                    options.field_name.as_deref(),
                )
                .await?,
            );
        }
        iter.close().await.map_err(Error::Storage)?;

        self.sort_commits_go_order(&mut commits);

        Ok(commits)
    }

    /// Sort commits to match Go DefraDB's ordering.
    ///
    /// Go's ordering for commits:
    /// 1. Group by docID first (documents in order they were created/discovered)
    /// 2. Within each document, sort by field ID: regular fields first (by name),
    ///    composite field (_C) last
    pub fn sort_commits_go_order(&self, commits: &mut [CommitRow]) {
        let mut doc_order = rapidhash::RapidHashMap::new();
        for commit in commits.iter() {
            let doc_id = commit
                .get("docID")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let next_index = doc_order.len();
            doc_order.entry(doc_id.to_string()).or_insert(next_index);
        }

        commits.sort_by(|a, b| {
            let doc_id_a = a.get("docID").and_then(|v| v.as_str()).unwrap_or("");
            let doc_id_b = b.get("docID").and_then(|v| v.as_str()).unwrap_or("");

            if doc_id_a != doc_id_b {
                return doc_order[doc_id_a].cmp(&doc_order[doc_id_b]);
            }

            let field_a = a.get("fieldName").and_then(|v| v.as_str()).unwrap_or("");
            let field_b = b.get("fieldName").and_then(|v| v.as_str()).unwrap_or("");

            match (field_a == "_C", field_b == "_C") {
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                _ => field_a.cmp(field_b),
            }
        });
    }

    /// Lists the commits below `start` (already listed) that lie at most
    /// `remaining_depth` heads down, each once, in Go's DAG-scan order.
    ///
    /// Heads are pushed in stored order and the last is popped first. Each
    /// commit is decided when popped, against the most depth it was already
    /// walked with: never walked, it is listed and its heads pushed; walked
    /// with less, its heads are pushed again without listing it, so nothing a
    /// shorter path reaches is lost; otherwise it is skipped. A commit already
    /// walked with [`UNLIMITED_DEPTH`] or more is always skipped, so an
    /// unlimited walk reads each block once (`proofs/lean/CommitsDepthCast.lean`).
    /// A block that does not load is skipped with what lies below it; the
    /// walk reads one snapshot, so it would not load on a later visit either.
    async fn traverse_depth(
        &self,
        txn: &DbTxn<S>,
        start: Cid,
        block: &defra_core::block::Block,
        remaining_depth: u64,
        options: &CommitsQueryOptions,
        doc_id: Option<&str>,
    ) -> Result<Vec<CommitRow>> {
        let mut commits = Vec::new();
        let mut deepest: RapidHashMap<Cid, u64> = RapidHashMap::new();
        deepest.insert(start, remaining_depth);
        let mut stack: Vec<(Cid, u64)> = Vec::new();
        Self::push_heads(&mut stack, block, remaining_depth);
        let mut budget = workers::Budget::new(TRAVERSE_YIELD_BLOCKS);

        while let Some((cid, remaining)) = stack.pop() {
            let list = match deepest.get(&cid) {
                None => true,
                Some(&walked) if walked < remaining && walked < UNLIMITED_DEPTH => false,
                Some(_) => continue,
            };
            deepest.insert(cid, remaining);
            budget.spend(1).await;

            let head_block = match self.load_block(txn, &cid).await {
                Ok(b) => b,
                Err(_) => continue,
            };
            if list {
                commits.extend(
                    self.block_to_commit_docs(
                        txn,
                        &cid,
                        &head_block,
                        doc_id,
                        options.field_name.as_deref(),
                    )
                    .await?,
                );
            }
            Self::push_heads(&mut stack, &head_block, remaining);
        }

        Ok(commits)
    }

    /// Pushes `block`'s heads, in stored order, with one less depth left.
    fn push_heads(stack: &mut Vec<(Cid, u64)>, block: &defra_core::block::Block, remaining: u64) {
        if remaining == 0 {
            return;
        }
        if let Some(ref heads) = block.heads {
            stack.extend(heads.iter().map(|head| (*head, remaining - 1)));
        }
    }

    /// Get all head CIDs from headstore
    async fn get_head_cids(
        &self,
        txn: &DbTxn<S>,
        options: &CommitsQueryOptions,
    ) -> Result<Vec<(Cid, Option<String>)>> {
        let headstore = txn.headstore()?;
        let mut cids = Vec::new();

        if options.doc_id.is_none() {
            let collection_ids = crate::block::heads::collections_with_heads(&headstore).await?;

            for collection_id in collection_ids {
                let heads =
                    crate::block::heads::live_collection_heads(&headstore, collection_id).await?;
                cids.extend(heads.live.into_iter().map(|cid| (cid, None)));
            }
        }

        let (doc_prefix, fixed_doc_id) = if let Some(ref doc_id) = options.doc_id {
            let systemstore = txn.systemstore()?;
            let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id).await? else {
                return Ok(cids);
            };
            let canonical_doc_id =
                crate::docid::map::get_doc_id(&systemstore, doc_ref.doc_short_id)
                    .await?
                    .ok_or_else(|| {
                        Error::InvalidDocument(format!(
                            "document short ID {} has no canonical DocID",
                            doc_ref.doc_short_id
                        ))
                    })?;
            (
                storage::keys::headstore::HeadstoreDocKey::document_prefix(doc_ref.doc_short_id),
                Some(canonical_doc_id),
            )
        } else {
            (b"/d/".to_vec(), None)
        };

        let opts = IterOptions::new().with_prefix(doc_prefix);
        let mut iter = crate::block::heads::document::iterator(&headstore, opts).await?;

        while let Some(pair) = iter.next().await.map_err(Error::Storage)? {
            // Key: /d/{short_id uvarint}/{field}/{cid} — the short-ID segment
            // is binary, so only the trailing CID segment is parseable.
            let key_str = String::from_utf8_lossy(&pair.key);
            if let Some(cid_str) = key_str.rsplit('/').next() {
                if let Ok(cid) = Cid::from_str(cid_str) {
                    let doc_id = if let Some(doc_id) = fixed_doc_id.as_ref() {
                        Some(doc_id.clone())
                    } else {
                        let Ok((_, doc_short_id)) =
                            storage::keys::doc_id_index::decode_doc_short_id_prefix(&pair.key[3..])
                        else {
                            continue;
                        };
                        let systemstore = txn.systemstore()?;
                        crate::docid::map::get_doc_id(&systemstore, doc_short_id).await?
                    };
                    if doc_id.is_some() {
                        cids.push((cid, doc_id));
                    }
                }
            }
        }
        iter.close().await.map_err(Error::Storage)?;

        Ok(cids)
    }
}
