//! Decides which peer is asked for which piece of a large value.
//!
//! No IO and no clock: the task that owns [`PieceFetches`] carries out each [`Step`]
//! and reports back with [`PieceFetches::finished`].

use std::collections::{BTreeMap, VecDeque};

use cid::Cid;
use rapidhash::{RapidHashMap, RapidHashSet};

use crate::transport::PeerId;

mod fill;
mod state;
mod types;

use state::{Fetch, Read, MAX_BAD_PEERS, MAX_HOLDERS};
pub use types::{End, FetchId, Limits, Outcome, PieceKey, ReadId, Step};

/// The fetch state machine. See [`PieceFetches::next_step`].
pub struct PieceFetches<Request> {
    limits: Limits,
    next_read: u64,
    next_fetch: u64,
    peers: Vec<PeerId>,
    reads: BTreeMap<ReadId, Read>,
    fetches: RapidHashMap<PieceKey, Fetch<Request>>,
    running: RapidHashMap<FetchId, PieceKey>,
    bad_peers: RapidHashSet<PeerId>,
    holders: RapidHashMap<Cid, PeerId>,
    steps: VecDeque<Step<Request>>,
}

impl<Request> PieceFetches<Request>
where
    Request: Clone,
{
    /// Creates a machine with no peers and no reads.
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            next_read: 0,
            next_fetch: 0,
            peers: Vec::new(),
            reads: BTreeMap::new(),
            fetches: RapidHashMap::default(),
            running: RapidHashMap::default(),
            bad_peers: RapidHashSet::default(),
            holders: RapidHashMap::default(),
            steps: VecDeque::new(),
        }
    }

    /// The peers connected now.
    pub fn set_peers(&mut self, peers: Vec<PeerId>) {
        self.peers = peers;
        let waiting = self.waiting_keys();
        self.end_stuck(waiting);
        self.fill();
    }

    /// Starts a read that needs `pieces`, each with the request that asks for it.
    pub fn start(&mut self, pieces: Vec<(PieceKey, Request)>) -> ReadId {
        let read = ReadId::new(self.next_read);
        self.next_read = self.next_read.wrapping_add(1);
        let mut missing = RapidHashSet::default();
        let mut queue = VecDeque::new();
        let mut fresh = Vec::new();
        for (key, request) in pieces {
            if !missing.insert(key.clone()) {
                continue;
            }
            match self.fetches.get_mut(&key) {
                Some(fetch) => fetch.readers.push(read),
                None => {
                    self.fetches.insert(
                        key.clone(),
                        Fetch {
                            request,
                            owner: read,
                            readers: vec![read],
                            running: None,
                            failed: RapidHashSet::default(),
                            lost: RapidHashSet::default(),
                        },
                    );
                    queue.push_back(key.clone());
                    fresh.push(key);
                }
            }
        }
        if missing.is_empty() {
            self.steps.push_back(Step::Ended {
                read,
                end: End::Whole,
            });
            return read;
        }
        self.reads.insert(
            read,
            Read {
                missing,
                queue,
                running: 0,
            },
        );
        self.end_stuck(fresh);
        self.fill();
        read
    }

    /// The caller gave up. No `Ended` step follows.
    pub fn cancel(&mut self, read: ReadId) {
        if !self.reads.contains_key(&read) {
            return;
        }
        self.end_read(read, None);
        self.fill();
    }

    /// Reports how the request of `fetch` ended.
    pub fn finished(&mut self, fetch: FetchId, outcome: Outcome) {
        let Some(key) = self.running.remove(&fetch) else {
            return;
        };
        let Some(entry) = self.fetches.get_mut(&key) else {
            return;
        };
        let Some((_, peer)) = entry.running.take() else {
            return;
        };
        let owner = entry.owner;
        if let Some(read) = self.reads.get_mut(&owner) {
            read.running = read.running.saturating_sub(1);
        }
        match outcome {
            Outcome::Stored => self.on_stored(&key, &peer),
            Outcome::Failed => {
                if let Some(entry) = self.fetches.get_mut(&key) {
                    entry.failed.insert(peer);
                }
                self.requeue_front(owner, &key);
                self.end_stuck(vec![key]);
            }
            Outcome::Lost => {
                if let Some(entry) = self.fetches.get_mut(&key) {
                    if !entry.lost.insert(peer.clone()) {
                        entry.failed.insert(peer);
                    }
                }
                self.requeue_front(owner, &key);
                self.end_stuck(vec![key]);
            }
            Outcome::BadBytes => {
                self.remember_bad(peer);
                self.requeue_front(owner, &key);
                let waiting = self.waiting_keys();
                self.end_stuck(waiting);
            }
            Outcome::NotStored(text) => {
                let readers = match self.fetches.get(&key) {
                    Some(entry) => entry.readers.clone(),
                    None => Vec::new(),
                };
                for read in readers {
                    self.end_read(read, Some(End::NotStored(text.clone())));
                }
            }
        }
        self.fill();
    }

    /// The next thing the owner has to carry out.
    pub fn next_step(&mut self) -> Option<Step<Request>> {
        self.steps.pop_front()
    }

    fn on_stored(&mut self, key: &PieceKey, peer: &PeerId) {
        let Some(entry) = self.fetches.remove(key) else {
            return;
        };
        self.remember_holder(&key.root, peer);
        for reader in entry.readers {
            let empty = match self.reads.get_mut(&reader) {
                Some(read) => {
                    read.missing.remove(key);
                    read.missing.is_empty()
                }
                None => false,
            };
            if empty {
                self.end_read(reader, Some(End::Whole));
            }
        }
    }

    fn remember_holder(&mut self, root: &Cid, peer: &PeerId) {
        if !self.holders.contains_key(root) && self.holders.len() >= MAX_HOLDERS {
            if let Some(any) = self.holders.keys().next().copied() {
                self.holders.remove(&any);
            }
        }
        self.holders.insert(*root, peer.clone());
    }

    fn remember_bad(&mut self, peer: PeerId) {
        if !self.bad_peers.contains(&peer) && self.bad_peers.len() >= MAX_BAD_PEERS {
            if let Some(any) = self.bad_peers.iter().next().cloned() {
                self.bad_peers.remove(&any);
            }
        }
        self.bad_peers.insert(peer);
    }

    fn requeue_front(&mut self, owner: ReadId, key: &PieceKey) {
        if let Some(read) = self.reads.get_mut(&owner) {
            read.queue.push_front(key.clone());
        }
    }

    /// Ends a read: `None` means it was cancelled and gets no `Ended` step.
    fn end_read(&mut self, id: ReadId, end: Option<End>) {
        let Some(read) = self.reads.remove(&id) else {
            return;
        };
        for key in read.missing {
            let mut passed = None;
            let empty = match self.fetches.get_mut(&key) {
                Some(fetch) => {
                    if let Some(pos) = fetch.readers.iter().position(|reader| *reader == id) {
                        fetch.readers.remove(pos);
                    }
                    match fetch.readers.first() {
                        None => true,
                        Some(next) if fetch.owner == id => {
                            fetch.owner = *next;
                            passed = Some((*next, fetch.running.is_some()));
                            false
                        }
                        Some(_) => false,
                    }
                }
                None => continue,
            };
            if empty {
                if let Some(fetch) = self.fetches.remove(&key) {
                    if let Some((fetch_id, _)) = fetch.running {
                        self.running.remove(&fetch_id);
                        self.steps.push_back(Step::Abort(fetch_id));
                    }
                }
                continue;
            }
            if let Some((next, running)) = passed {
                if let Some(reader) = self.reads.get_mut(&next) {
                    if running {
                        reader.running += 1;
                    } else {
                        reader.queue.push_back(key);
                    }
                }
            }
        }
        if let Some(end) = end {
            self.steps.push_back(Step::Ended { read: id, end });
        }
    }

    fn waiting_keys(&self) -> Vec<PieceKey> {
        self.fetches
            .iter()
            .filter(|(_, fetch)| fetch.running.is_none())
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Ends every read of a piece in `keys` that no peer is left to ask for.
    fn end_stuck<I>(&mut self, keys: I)
    where
        I: IntoIterator<Item = PieceKey>,
    {
        let mut unavailable = Vec::new();
        for key in keys {
            let stuck = match self.fetches.get(&key) {
                Some(fetch) => fetch.running.is_none() && !self.has_peer(fetch),
                None => false,
            };
            if stuck {
                unavailable.push(key);
            }
        }
        for key in unavailable {
            let readers = match self.fetches.get(&key) {
                Some(fetch) => fetch.readers.clone(),
                None => continue,
            };
            for read in readers {
                self.end_read(read, Some(End::Unavailable(key.clone())));
            }
        }
    }

    fn has_peer(&self, fetch: &Fetch<Request>) -> bool {
        self.peers
            .iter()
            .any(|peer| !self.bad_peers.contains(peer) && !fetch.failed.contains(peer))
    }
}

#[cfg(test)]
mod tests;
