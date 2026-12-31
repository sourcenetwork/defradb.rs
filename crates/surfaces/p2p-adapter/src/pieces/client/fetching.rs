//! Carries out the steps the fetch state machine decides for this node.

use std::ops::Range;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Weak};
use std::time::Duration;

use cid::Cid;
use defra_core::{ListRoot, PieceHash, PieceList};
use futures::FutureExt;
use p2p::piece_fetch::{End, FetchId, Limits, Outcome, PieceFetches, PieceKey, ReadId, Step};
use p2p::rt::{mpsc, oneshot, select};
use p2p::transport::PeerId;
use rapidhash::RapidHashMap;
use storage::stores::piece_layout::CAP;

use super::link::PeerLink;
use crate::pieces::message::{Error, PieceReply, PieceRequest, Want};

/// The longest list reply this node reads.
const MAX_LIST: usize = 64 * 1024 * 1024;

/// A reply of a range carries the window's bytes and the reply's own encoding.
const REPLY_SLACK: usize = 1024;

/// What one fetch brings, and how to check it.
#[derive(Debug, Clone)]
pub(super) struct Wanted {
    pub(super) doc_id: String,
    pub(super) block: Cid,
    pub(super) root: ListRoot,
    /// The piece and its place in the stored bytes; `None` for the list.
    pub(super) piece: Option<(PieceHash, Range<u64>)>,
}

/// A read that waits for `pieces`.
pub(super) struct Start {
    pub(super) pieces: Vec<(PieceKey, Wanted)>,
    pub(super) peers: Vec<PeerId>,
    pub(super) ended: oneshot::Sender<End>,
}

/// What the reads tell the task that runs the fetches.
pub(super) enum Message {
    Start(Start),
    /// A read stopped waiting, so its fetches may stop now.
    GaveUp,
}

/// A read's wait for its pieces. Dropped early it wakes the task, or a silent
/// peer would hold the read's slots until its patience ends.
pub(super) struct Waiting {
    end: Option<oneshot::Receiver<End>>,
    starts: mpsc::Sender<Message>,
}

impl Waiting {
    /// `None` when the task is gone.
    pub(super) async fn start(
        starts: &mpsc::Sender<Message>,
        pieces: Vec<(PieceKey, Wanted)>,
        peers: Vec<PeerId>,
    ) -> Option<Self> {
        let (ended, end) = oneshot::channel();
        // Made before the send: a send given up half way may still arrive.
        let waiting = Self {
            end: Some(end),
            starts: starts.clone(),
        };
        let start = Start {
            pieces,
            peers,
            ended,
        };
        starts.send(Message::Start(start)).await.ok()?;
        Some(waiting)
    }

    /// How the read ended, or `None` when the task stopped before that.
    pub(super) async fn end(mut self) -> Option<End> {
        let ended = self.end.as_mut()?.await.ok();
        self.end = None;
        ended
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // The task looks for a closed receiver, so it closes before the message.
        if self.end.take().is_some() {
            // A full queue wakes the task by itself.
            let _ = self.starts.try_send(Message::GaveUp);
        }
    }
}

/// Runs every fetch of the node until its senders are gone or the task is stopped.
pub(super) async fn run(
    edge: edge::Edge,
    link: Arc<dyn PeerLink>,
    db: Weak<db::DB>,
    patience: Duration,
    mut starts: mpsc::Receiver<Message>,
) {
    let mut fetches = PieceFetches::new(Limits::default());
    let mut waiting: RapidHashMap<ReadId, oneshot::Sender<End>> = RapidHashMap::default();
    // Dropping a sender stops its fetch.
    let mut running: RapidHashMap<FetchId, oneshot::Sender<()>> = RapidHashMap::default();
    let mut requests = edge::TaskSet::new(edge);
    loop {
        if requests.is_empty() {
            match starts.recv().await {
                Some(Message::Start(start)) => begin(&mut fetches, &mut waiting, start),
                Some(Message::GaveUp) => {}
                None => return,
            }
        } else {
            select! {
                start = starts.recv() => match start {
                    Some(Message::Start(start)) => begin(&mut fetches, &mut waiting, start),
                    Some(Message::GaveUp) => {}
                    None => return,
                },
                joined = requests.join_next() => {
                    if let Some(Ok(Some((fetch, outcome)))) = joined {
                        running.remove(&fetch);
                        fetches.finished(fetch, outcome);
                    }
                },
            }
        }
        // A caller that gave up dropped its receiver.
        let given_up: Vec<ReadId> = waiting
            .iter()
            .filter(|(_, ended)| ended.is_closed())
            .map(|(read, _)| *read)
            .collect();
        for read in given_up {
            waiting.remove(&read);
            fetches.cancel(read);
        }
        while let Some(step) = fetches.next_step() {
            match step {
                Step::Send {
                    fetch,
                    peer,
                    request,
                } => {
                    let link = Arc::clone(&link);
                    let db = db.clone();
                    let (stop, stopped) = oneshot::channel();
                    requests.spawn(async move {
                        select! {
                            _ = stopped => None,
                            outcome = bring(link, db, patience, peer, request) => {
                                Some((fetch, outcome))
                            }
                        }
                    });
                    running.insert(fetch, stop);
                }
                Step::Abort(fetch) => {
                    running.remove(&fetch);
                }
                Step::Ended { read, end } => {
                    if let Some(ended) = waiting.remove(&read) {
                        let _ = ended.send(end);
                    }
                }
            }
        }
    }
}

fn begin(
    fetches: &mut PieceFetches<Wanted>,
    waiting: &mut RapidHashMap<ReadId, oneshot::Sender<End>>,
    start: Start,
) {
    fetches.set_peers(start.peers);
    let read = fetches.start(start.pieces);
    waiting.insert(read, start.ended);
}

/// One fetch, with a panic turned into a failed outcome so its read never waits
/// for it.
async fn bring(
    link: Arc<dyn PeerLink>,
    db: Weak<db::DB>,
    patience: Duration,
    peer: PeerId,
    wanted: Wanted,
) -> Outcome {
    match AssertUnwindSafe(fetch_one(link, db, patience, peer, wanted))
        .catch_unwind()
        .await
    {
        Ok(outcome) => outcome,
        Err(_) => Outcome::NotStored("the fetch panicked".into()),
    }
}

async fn fetch_one(
    link: Arc<dyn PeerLink>,
    db: Weak<db::DB>,
    patience: Duration,
    peer: PeerId,
    mut wanted: Wanted,
) -> Outcome {
    match wanted.piece.take() {
        None => bring_list(link, db, patience, peer, wanted).await,
        Some((hash, range)) => bring_piece(link, db, patience, peer, wanted, hash, range).await,
    }
}

/// One peer's bytes for `request`, under `patience` and the reply's `limit`.
async fn ask(
    link: &Arc<dyn PeerLink>,
    peer: &PeerId,
    request: &PieceRequest,
    limit: usize,
    patience: Duration,
) -> Result<Vec<u8>, Outcome> {
    let reply = match link.ask(peer, request, limit, patience).await {
        Ok(reply) => reply,
        Err(error @ Error::Stream(_)) => {
            tracing::debug!(%peer, %error, "a peer was lost during a piece fetch");
            return Err(Outcome::Lost);
        }
        Err(error) => return Err(failed(peer, &error.to_string())),
    };
    match reply {
        PieceReply::Bytes(bytes) => Ok(bytes),
        PieceReply::Refused(reason) => Err(failed(peer, &format!("refused: {reason}"))),
        PieceReply::Missing => Err(failed(peer, "missing")),
        PieceReply::BadRange { size } => Err(failed(peer, &format!("bad range: {size}"))),
    }
}

fn failed(peer: &PeerId, reason: &str) -> Outcome {
    tracing::debug!(%peer, reason, "a piece fetch from a peer failed");
    Outcome::Failed
}

fn bad_bytes(peer: &PeerId, name: &Cid) -> Outcome {
    tracing::debug!(%peer, "piece bytes do not hash to the piece name. Name: {name}");
    Outcome::BadBytes
}

async fn bring_list(
    link: Arc<dyn PeerLink>,
    db: Weak<db::DB>,
    patience: Duration,
    peer: PeerId,
    wanted: Wanted,
) -> Outcome {
    let request = PieceRequest::new(
        wanted.doc_id.clone(),
        wanted.block,
        wanted.root.to_cid(),
        Want::List,
    );
    let bytes = match ask(&link, &peer, &request, MAX_LIST, patience).await {
        Ok(bytes) => bytes,
        Err(outcome) => return outcome,
    };
    if ListRoot::of(&bytes) != wanted.root {
        return bad_bytes(&peer, &wanted.root.to_cid());
    }
    let Some(db) = db.upgrade() else {
        return Outcome::NotStored("the database is closing".into());
    };
    let doc_id = wanted.doc_id.clone();
    let pool_db = Arc::clone(&db);
    let stored = workers::run_on(
        db.pool(),
        workers::Target::LeastLoaded,
        move || async move {
            let list = PieceList::decode(&bytes).map_err(|error| error.to_string())?;
            pool_db
                .piece_store()
                .put_list_for(&doc_id, &list)
                .await
                .map(|_| ())
                .map_err(|error| error.to_string())
        },
    )
    .await;
    stored_outcome(stored)
}

async fn bring_piece(
    link: Arc<dyn PeerLink>,
    db: Weak<db::DB>,
    patience: Duration,
    peer: PeerId,
    wanted: Wanted,
    hash: PieceHash,
    range: Range<u64>,
) -> Outcome {
    let mut joined = Vec::new();
    let mut start = range.start;
    while start < range.end {
        let end = (start + CAP as u64).min(range.end);
        let len = (end - start) as usize;
        let request = PieceRequest::new(
            wanted.doc_id.clone(),
            wanted.block,
            wanted.root.to_cid(),
            Want::Stored { start, end },
        );
        let bytes = match ask(&link, &peer, &request, len + REPLY_SLACK, patience).await {
            Ok(bytes) => bytes,
            Err(outcome) => return outcome,
        };
        if bytes.len() != len {
            return bad_bytes(&peer, &hash.to_cid());
        }
        joined.extend_from_slice(&bytes);
        start = end;
    }
    if PieceHash::of(&joined) != hash {
        return bad_bytes(&peer, &hash.to_cid());
    }
    let Some(db) = db.upgrade() else {
        return Outcome::NotStored("the database is closing".into());
    };
    let doc_id = wanted.doc_id.clone();
    let root = wanted.root;
    let pool_db = Arc::clone(&db);
    let stored = workers::run_on(
        db.pool(),
        workers::Target::LeastLoaded,
        move || async move {
            pool_db
                .piece_store()
                .put_piece_for(&doc_id, root, hash, &joined)
                .await
                .map_err(|error| error.to_string())
        },
    )
    .await;
    stored_outcome(stored)
}

fn stored_outcome<E>(stored: Result<Result<(), String>, E>) -> Outcome
where
    E: std::fmt::Display,
{
    match stored {
        Ok(Ok(())) => Outcome::Stored,
        Ok(Err(text)) => Outcome::NotStored(text),
        Err(error) => Outcome::NotStored(error.to_string()),
    }
}
