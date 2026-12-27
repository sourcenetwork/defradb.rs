//! Brings the missing pieces of large Blob values from connected peers.

use std::future::Future;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use p2p::piece_fetch::{End, PieceKey};
use p2p::rt::{mpsc, oneshot};
use query::fetcher::{BlobFetch, BlobFetched, BlobMissing, BlobSource};

mod fetching;
mod link;
#[cfg(test)]
mod tests;

use fetching::{Message, Waiting, Wanted};
pub(crate) use link::{PeerLink, PincLink};

pub(crate) struct PieceSupply {
    link: Arc<dyn PeerLink>,
    /// Weak, because the database holds this supply.
    db: Weak<db::DB>,
    merges: Weak<db::merge::DbMergeHandler>,
    starts: mpsc::Sender<Message>,
}

impl PieceSupply {
    /// The supply, and the task that must run for it to answer.
    pub(crate) fn new(
        edge: edge::Edge,
        link: Arc<dyn PeerLink>,
        db: &Arc<db::DB>,
        merges: &Arc<db::merge::DbMergeHandler>,
        patience: Duration,
    ) -> (Arc<Self>, impl Future<Output = ()> + Send + 'static) {
        let (starts, ends) = mpsc::channel(256);
        let supply = Arc::new(Self {
            link: Arc::clone(&link),
            db: Arc::downgrade(db),
            merges: Arc::downgrade(merges),
            starts,
        });
        let task = fetching::run(edge, link, Arc::downgrade(db), patience, ends);
        (supply, task)
    }

    /// What the fetch of `wanted` needs, or the answer it ends with.
    async fn plan(&self, wanted: &BlobFetch) -> Result<Plan, BlobFetched> {
        let source = BlobSource::parse(&wanted.source, wanted.sealed)
            .map_err(|error| BlobFetched::Failed(error.to_string()))?;
        let root = source.root();
        let Some(db) = self.db.upgrade() else {
            return Err(BlobFetched::Failed("the database is closing".into()));
        };
        let Some(merges) = self.merges.upgrade() else {
            return Err(BlobFetched::Failed("the merge handler is gone".into()));
        };
        let doc_id = wanted.doc_id.clone();
        let commit = workers::run_on(
            db.pool(),
            workers::Target::LeastLoaded,
            move || async move { merges.blob_commit(&doc_id, root).await },
        )
        .await;
        let (field, commit) = match commit {
            Ok(Ok(Some(found))) => found,
            Ok(Ok(None)) => return Err(BlobFetched::Unavailable { version: None }),
            Ok(Err(error)) => return Err(BlobFetched::Failed(error.to_string())),
            Err(error) => return Err(BlobFetched::Failed(error.to_string())),
        };
        let pieces = match &wanted.missing {
            BlobMissing::List => {
                let key = PieceKey {
                    doc_id: wanted.doc_id.clone(),
                    root: root.to_cid(),
                    piece: None,
                };
                let item = Wanted {
                    doc_id: wanted.doc_id.clone(),
                    field,
                    block: commit,
                    root,
                    piece: None,
                };
                vec![(key, item)]
            }
            BlobMissing::Pieces(places) => {
                let list_db = Arc::clone(&db);
                let list = workers::run_on(
                    db.pool(),
                    workers::Target::LeastLoaded,
                    move || async move { list_db.piece_store().get_list(root).await },
                )
                .await;
                let list = match list {
                    Ok(Ok(Some(list))) => list,
                    Ok(Ok(None)) => {
                        return Err(BlobFetched::Failed(format!(
                            "the list of {} is not here",
                            wanted.doc_id
                        )))
                    }
                    Ok(Err(error)) => return Err(BlobFetched::Failed(error.to_string())),
                    Err(error) => return Err(BlobFetched::Failed(error.to_string())),
                };
                let mut sorted = places.clone();
                sorted.sort_unstable();
                sorted.dedup();
                let entries = list.entries();
                let mut out = Vec::with_capacity(sorted.len());
                let mut offset = 0u64;
                let mut walked = 0usize;
                for place in sorted {
                    let Some(entry) = entries.get(place) else {
                        return Err(BlobFetched::Failed(format!(
                            "the list of {} has no piece {place}",
                            wanted.doc_id
                        )));
                    };
                    while walked < place {
                        offset += entries[walked].len() as u64;
                        walked += 1;
                    }
                    let start = offset;
                    offset += entry.len() as u64;
                    walked = place + 1;
                    let hash = entry.hash();
                    let key = PieceKey {
                        doc_id: wanted.doc_id.clone(),
                        root: root.to_cid(),
                        piece: Some(hash.to_cid()),
                    };
                    let item = Wanted {
                        doc_id: wanted.doc_id.clone(),
                        field: field.clone(),
                        block: commit,
                        root,
                        piece: Some((hash, start..offset)),
                    };
                    out.push((key, item));
                }
                out
            }
        };
        Ok(Plan { commit, pieces })
    }
}

struct Plan {
    commit: cid::Cid,
    pieces: Vec<(PieceKey, Wanted)>,
}

#[async_trait]
impl db::read::blob::BlobSupply for PieceSupply {
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched {
        let plan = match self.plan(wanted).await {
            Ok(plan) => plan,
            Err(answer) => return answer,
        };
        let version = Some(plan.commit.to_string());
        let peers = match self.link.connected().await {
            Ok(peers) => peers,
            Err(error) => {
                tracing::warn!(%error, "connected peers could not be read");
                return BlobFetched::Unavailable { version };
            }
        };
        let Some(waiting) = Waiting::start(&self.starts, plan.pieces, peers).await else {
            return BlobFetched::Unavailable { version };
        };
        match waiting.end().await {
            Some(End::Whole) => BlobFetched::Here,
            Some(End::Unavailable(_)) | None => BlobFetched::Unavailable { version },
            Some(End::NotStored(text)) => {
                tracing::warn!(%text, "fetched pieces could not be stored");
                BlobFetched::Failed(text)
            }
        }
    }
}
