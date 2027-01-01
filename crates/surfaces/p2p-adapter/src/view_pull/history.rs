//! The group headers that lie between a received version and the versions
//! its group holds here, fetched before the two are compared
//! (`defra.view.sync.admission.ancestry_fetch`): from one connected peer
//! after another, a bounded number of bytes from each, and never waited for
//! once every peer was asked (`proofs/tla/ViewHistoryFetch.tla`).

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use cid::Cid;
use defra_core::view_block::{GroupHeader, GroupShape};
use defra_pinc::prolly_pull::{Pull, PullWalk};
use p2p::transport::PeerId;
use prolly::Store;
use rapidhash::{HashSetExt, RapidHashSet};
use views::sync::check_ancestor;
use workers::Target;

use crate::{P2PError, P2PResult};

/// The most rounds of header fetches one peer is asked: each round fetches
/// the headers the last one showed missing, one level of history further
/// down.
const MAX_ROUNDS: usize = 64;

/// A stream a peer serves a view's blocks on.
#[async_trait]
pub(crate) trait BlockStream: Send {
    /// Fetches from the front of `wanted` until the blocks reach `limit`
    /// bytes ([`Pull::fetch_within`]).
    async fn fetch(
        &mut self,
        wanted: &mut VecDeque<Cid>,
        limit: usize,
    ) -> P2PResult<Vec<(Cid, Vec<u8>)>>;
}

#[async_trait]
impl BlockStream for Pull {
    async fn fetch(
        &mut self,
        wanted: &mut VecDeque<Cid>,
        limit: usize,
    ) -> P2PResult<Vec<(Cid, Vec<u8>)>> {
        Ok(self.fetch_within(wanted, limit).await?)
    }
}

#[async_trait]
impl<S> BlockStream for PullWalk<'_, S>
where
    S: Store + Send + Sync,
{
    async fn fetch(
        &mut self,
        wanted: &mut VecDeque<Cid>,
        limit: usize,
    ) -> P2PResult<Vec<(Cid, Vec<u8>)>> {
        Ok(self.fetch_within(wanted, limit).await?)
    }
}

/// The versions one admission takes, and the headers fetched so far to
/// compare them with their groups' heads here.
pub(crate) struct History {
    db: Weak<db::DB>,
    view: u32,
    definition: String,
    versions: Arc<Vec<(Cid, GroupHeader)>>,
    /// The bytes one peer may send, and the bytes of headers kept.
    limit: usize,
    held: usize,
    blocks: Vec<(Cid, Vec<u8>)>,
    headers: Arc<Vec<(Cid, GroupHeader)>>,
}

impl History {
    /// The history of `versions` of `definition` of the view `view`, of
    /// which at most `limit` bytes are taken from one peer or kept, and the
    /// rest of the reply that reached the limit.
    pub(crate) fn new(
        db: Weak<db::DB>,
        view: u32,
        definition: String,
        versions: Vec<(Cid, GroupHeader)>,
        limit: usize,
    ) -> Self {
        Self {
            db,
            view,
            definition,
            versions: Arc::new(versions),
            limit,
            held: 0,
            blocks: Vec::new(),
            headers: Arc::default(),
        }
    }

    /// Whether the headers here are all the comparison needs.
    pub(crate) async fn is_whole(&self) -> P2PResult<bool> {
        Ok(self.missing().await?.is_empty())
    }

    /// Whether no more is fetched, whoever has it.
    pub(crate) fn is_full(&self) -> bool {
        self.held >= self.limit
    }

    /// The headers fetched, for the admission to store.
    pub(crate) fn into_blocks(self) -> Vec<(Cid, Vec<u8>)> {
        self.blocks
    }

    /// Asks `peer`, on `stream`, for the headers still missing, back to the
    /// versions compared with or as far as it has them. A block that is no
    /// header of the view's `shape` counts as one the peer lacks, and is
    /// dropped as it arrives.
    pub(crate) async fn fetch_from<S>(
        &mut self,
        peer: &PeerId,
        stream: &mut S,
        shape: &GroupShape,
    ) -> P2PResult<()>
    where
        S: BlockStream,
    {
        let mut taken = 0;
        let mut unavailable = RapidHashSet::new();
        for _ in 0..MAX_ROUNDS {
            let mut asked = self.missing().await?;
            asked.retain(|cid| !unavailable.contains(cid));
            if asked.is_empty() {
                return Ok(());
            }
            let mut wanted: VecDeque<Cid> = asked.iter().copied().collect();
            while !wanted.is_empty() {
                if taken >= self.limit || self.is_full() {
                    tracing::warn!(
                        %peer,
                        view = self.view,
                        limit = self.limit,
                        "a view version's history passed the limit; the version is compared without the rest"
                    );
                    return Ok(());
                }
                let from = asked.len() - wanted.len();
                // One reply at a time, so what is not a header is dropped
                // before the next one is asked for.
                let mut got = stream.fetch(&mut wanted, 1).await?.into_iter().peekable();
                for cid in &asked[from..asked.len() - wanted.len()] {
                    let Some((_, bytes)) = got.next_if(|(held, _)| held == cid) else {
                        unavailable.insert(*cid);
                        continue;
                    };
                    taken += bytes.len();
                    match check_ancestor(cid, &bytes, shape) {
                        Ok(header) => {
                            self.held += bytes.len();
                            self.blocks.push((*cid, bytes));
                            Arc::make_mut(&mut self.headers).push((*cid, header));
                        }
                        Err(refusal) => {
                            tracing::warn!(%peer, %cid, reason = %refusal, "view header refused");
                            unavailable.insert(*cid);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// The headers this node still lacks, read on a database worker.
    async fn missing(&self) -> P2PResult<Vec<Cid>> {
        let db = self
            .db
            .upgrade()
            .ok_or_else(|| P2PError::transport("the database is closed"))?;
        let pool = db.pool().cloned();
        let (view, definition) = (self.view, self.definition.clone());
        let (versions, headers) = (Arc::clone(&self.versions), Arc::clone(&self.headers));
        Ok(
            workers::run_on(pool.as_ref(), Target::LeastLoaded, move || async move {
                db.view_missing_ancestors(view, definition, versions, headers)
                    .await
            })
            .await??,
        )
    }
}
