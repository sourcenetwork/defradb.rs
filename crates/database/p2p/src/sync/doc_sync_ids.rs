//! The documents a doc sync request covers, the same on every path that serves it.

use cid::Cid;
use rapidhash::{HashSetExt, RapidHashSet};
use sha2::{Digest, Sha256};

use super::head_provider::DocumentHeadProvider;
use crate::error::{Error, Result};

/// A doc sync request that covers more documents than the node serves at once.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum TooMany {
    #[error("DocSyncRequest contains {count} doc IDs, exceeding the limit of {max}")]
    Requested { count: usize, max: usize },
    #[error("DocSyncRequest with its documents' chunks exceeds the limit of {max} doc IDs")]
    WithChunks { count: usize, max: usize },
}

impl TooMany {
    /// How many documents the request had reached when it went over.
    pub(crate) fn count(&self) -> usize {
        match self {
            Self::Requested { count, .. } | Self::WithChunks { count, .. } => *count,
        }
    }
}

impl From<TooMany> for Error {
    fn from(refusal: TooMany) -> Self {
        Error::InvalidConfig(refusal.to_string())
    }
}

/// Why a document sync cannot list every document a request covers.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FollowerError {
    /// The request covers more documents than the node serves at once.
    #[error(transparent)]
    TooMany(#[from] TooMany),
    /// A requested document's followers could not be listed.
    #[error(transparent)]
    Lookup(#[from] Error),
}

impl From<FollowerError> for Error {
    fn from(error: FollowerError) -> Self {
        match error {
            FollowerError::TooMany(refusal) => refusal.into(),
            FollowerError::Lookup(error) => error,
        }
    }
}

/// The requested documents, then the chunks a peer can't make, each once; refused past `max`.
/// Each costs a head lookup and a reply item, so the chunks count too.
/// A document whose followers cannot be listed fails the request rather than
/// silently omitting its followers.
pub(crate) async fn with_followers<P>(
    provider: &P,
    doc_ids: &[String],
    max: usize,
) -> std::result::Result<Vec<String>, FollowerError>
where
    P: DocumentHeadProvider + ?Sized,
{
    let mut seen: RapidHashSet<String> = RapidHashSet::default();
    let mut all: Vec<String> = Vec::with_capacity(doc_ids.len());
    for doc_id in doc_ids {
        if seen.insert(doc_id.clone()) {
            all.push(doc_id.clone());
        }
    }
    if all.len() > max {
        return Err(TooMany::Requested {
            count: all.len(),
            max,
        }
        .into());
    }
    let requested = all.clone();
    for doc_id in &requested {
        let followers = provider.following_doc_ids(doc_id).await?;
        all.extend(
            followers
                .into_iter()
                .filter(|follower| seen.insert(follower.clone())),
        );
        if all.len() > max {
            return Err(TooMany::WithChunks {
                count: all.len(),
                max,
            }
            .into());
        }
    }
    Ok(all)
}

pub(crate) fn check_doc_id_limit(count: usize, max: usize) -> std::result::Result<(), TooMany> {
    if count > max {
        return Err(TooMany::Requested { count, max });
    }
    Ok(())
}

fn dedupe(doc_ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = RapidHashSet::new();
    doc_ids
        .into_iter()
        .filter(|doc_id| seen.insert(doc_id.clone()))
        .collect()
}

/// A stable digest of the requested documents' current heads. Paging carries
/// it between replies so a parent edit cannot be mistaken for a complete sync
/// of the older head's followers.
pub(crate) async fn snapshot<P>(provider: &P, doc_ids: &[String]) -> Result<String>
where
    P: DocumentHeadProvider + ?Sized,
{
    let mut doc_ids = dedupe(doc_ids.iter().cloned());
    doc_ids.sort_unstable();
    let mut hasher = Sha256::new();
    for doc_id in doc_ids {
        hasher.update((doc_id.len() as u64).to_be_bytes());
        hasher.update(doc_id.as_bytes());
        let mut heads = provider.get_document_heads(&doc_id).await?;
        heads.sort_unstable_by_key(Cid::to_bytes);
        hasher.update((heads.len() as u64).to_be_bytes());
        for head in heads {
            let bytes = head.to_bytes();
            hasher.update((bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
    }
    Ok(format!("sha256:{}", hex::encode(hasher.finalize())))
}

/// One bounded page of a paged sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocIdPage {
    pub(crate) doc_ids: Vec<String>,
    pub(crate) next_after: Option<String>,
    pub(crate) next_followers_only: bool,
}

/// One bounded page of the requested documents and their followers.
///
/// The first page carries every requested document in request order, so a
/// requester never waits for the parent behind an arbitrarily sorted chunk
/// set. Later pages carry only followers, deduplicated and ordered by document
/// ID. `start_after` resumes after the previous follower page's last candidate.
/// Each page re-reads the followers; with chunk collections bounded at the
/// current sizes this is small, and an index seek can replace it if follower
/// counts grow enough to justify the extra storage. A document whose followers
/// cannot be listed fails the page rather than sending a partial page.
pub(crate) async fn page_with_followers<P>(
    provider: &P,
    doc_ids: &[String],
    followers_only: bool,
    start_after: Option<&str>,
    max: usize,
) -> Result<DocIdPage>
where
    P: DocumentHeadProvider + ?Sized,
{
    if max == 0 {
        return Ok(DocIdPage {
            doc_ids: Vec::new(),
            next_after: None,
            next_followers_only: false,
        });
    }
    if !followers_only {
        return Ok(DocIdPage {
            doc_ids: dedupe(doc_ids.iter().cloned())
                .into_iter()
                .take(max)
                .collect(),
            next_after: None,
            next_followers_only: true,
        });
    }

    let requested: RapidHashSet<&str> = doc_ids.iter().map(String::as_str).collect();
    let mut candidates = RapidHashSet::new();
    for doc_id in doc_ids {
        let followers = provider.following_doc_ids(doc_id).await?;
        candidates.extend(
            followers
                .into_iter()
                .filter(|follower| !requested.contains(follower.as_str())),
        );
    }
    let mut candidates: Vec<_> = candidates.into_iter().collect();
    candidates.sort_unstable();
    if let Some(start_after) = start_after {
        candidates.retain(|doc_id| doc_id.as_str() > start_after);
    }
    let next_after = (candidates.len() > max).then(|| candidates[max - 1].clone());
    candidates.truncate(max);
    Ok(DocIdPage {
        doc_ids: candidates,
        next_after,
        next_followers_only: false,
    })
}

#[cfg(test)]
#[path = "doc_sync_ids_tests.rs"]
mod tests;
