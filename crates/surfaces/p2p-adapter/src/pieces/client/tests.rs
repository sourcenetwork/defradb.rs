use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use db::DB;
use defra_core::{ListRoot, PieceList, RequestContext};
use p2p::piece_fetch::{End, PieceKey};
use p2p::rt::time::timeout;
use p2p::rt::{mpsc, spawn, Task};
use p2p::transport::PeerId;
use regolith::sync::{unbounded, SegQueue, UnboundedReceiver, UnboundedSender};
use storage::stores::piece_layout::CAP;

use super::fetching::{run, Message, Waiting, Wanted};
use super::link::PeerLink;
use crate::pieces::message::{Error, PieceReply, PieceRequest, Want};
use crate::pieces::server_tests::{
    bytes, create_as, harness_with, node, pieces_root_of, stored_block, Created, Harness, LARGE,
    OWNER, SDL,
};

const PATIENCE: Duration = Duration::from_millis(200);
const WINDOWS: &str =
    "type Recording { title: String audio: Blob @pieces(min: 1024, avg: 2048, max: 4096) }";
const FIXED: &str = "type Recording { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";
const MIB: usize = 1024 * 1024;

/// Answers from real piece servers, without a socket.
struct FakeLink {
    peers: Vec<(PeerId, Behaviour)>,
    asked: SegQueue<(PeerId, Want)>,
    /// Says `true` when a silent peer is asked and `false` when that request is dropped.
    silent: UnboundedSender<bool>,
}

enum Behaviour {
    Serves(Arc<Harness>),
    /// Holds only the stored bytes before this offset.
    HoldsUpTo(Arc<Harness>, u64),
    /// Its link ends at the first request; it answers from then on.
    Restarts(Arc<Harness>, AtomicBool),
    /// Serves the list, and zero bytes for every piece range.
    LiesAboutPieces(Arc<Harness>),
    Refuses,
    Lies,
    Silent,
}

/// A request a silent peer is keeping open.
struct Asking(UnboundedSender<bool>);

impl Asking {
    fn open(silent: &UnboundedSender<bool>) -> Self {
        let _ = silent.try_send(true);
        Self(silent.clone())
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        let _ = self.0.try_send(false);
    }
}

#[async_trait]
impl PeerLink for FakeLink {
    async fn connected(&self) -> Result<Vec<PeerId>, Error> {
        Ok(self.peers.iter().map(|(peer, _)| peer.clone()).collect())
    }

    async fn ask(
        &self,
        peer: &PeerId,
        request: &PieceRequest,
        _limit: usize,
        patience: Duration,
    ) -> Result<PieceReply, Error> {
        self.asked.push((peer.clone(), request.want));
        let behaviour = self
            .peers
            .iter()
            .find(|(candidate, _)| candidate == peer)
            .map(|(_, behaviour)| behaviour);
        match behaviour {
            Some(Behaviour::Serves(harness)) => {
                Ok(harness.server.answer(peer, request.clone()).await)
            }
            Some(Behaviour::HoldsUpTo(harness, held)) => match request.want {
                Want::Stored { end, .. } if end > *held => Ok(PieceReply::Missing),
                _ => Ok(harness.server.answer(peer, request.clone()).await),
            },
            Some(Behaviour::Restarts(harness, is_back)) => {
                if !is_back.swap(true, Ordering::Relaxed) {
                    let lost = p2p::Error::Transport("the peer stopped answering".into());
                    return Err(Error::Stream(lost.into()));
                }
                Ok(harness.server.answer(peer, request.clone()).await)
            }
            Some(Behaviour::LiesAboutPieces(harness)) => Ok(match request.want {
                Want::List => harness.server.answer(peer, request.clone()).await,
                Want::Stored { start, end } => PieceReply::Bytes(vec![0u8; (end - start) as usize]),
            }),
            Some(Behaviour::Refuses) | None => Ok(PieceReply::Refused("not yours".into())),
            Some(Behaviour::Lies) => Ok(match request.want {
                Want::List => PieceReply::Bytes(b"junk".to_vec()),
                Want::Stored { start, end } => PieceReply::Bytes(vec![0u8; (end - start) as usize]),
            }),
            Some(Behaviour::Silent) => {
                let _asking = Asking::open(&self.silent);
                let _ = timeout(patience, std::future::pending::<()>()).await;
                Err(Error::Silent)
            }
        }
    }
}

impl FakeLink {
    fn asked(&self) -> Vec<(PeerId, Want)> {
        let mut out = Vec::new();
        while let Some(item) = self.asked.pop() {
            out.push(item);
        }
        out
    }
}

fn peer(name: &str) -> PeerId {
    PeerId::new(name.to_string())
}

struct Reader {
    db: Arc<DB>,
    link: Arc<FakeLink>,
    silent: UnboundedReceiver<bool>,
    starts: mpsc::Sender<Message>,
    _task: Task<()>,
}

async fn reader(sdl: &str, peers: Vec<(PeerId, Behaviour)>) -> Reader {
    patient_reader(sdl, peers, PATIENCE).await
}

async fn patient_reader(sdl: &str, peers: Vec<(PeerId, Behaviour)>, patience: Duration) -> Reader {
    let (db, _) = node(sdl).await;
    let (asking, silent) = unbounded();
    let link = Arc::new(FakeLink {
        peers,
        asked: SegQueue::new(),
        silent: asking,
    });
    let dyn_link: Arc<dyn PeerLink> = Arc::clone(&link) as Arc<dyn PeerLink>;
    let (starts, ends) = mpsc::channel(256);
    let task = spawn(run(
        edge::testing::edge(),
        dyn_link,
        Arc::downgrade(&db),
        patience,
        ends,
    ));
    Reader {
        db,
        link,
        silent,
        starts,
        _task: task,
    }
}

impl Reader {
    async fn start(&self, peers: Vec<PeerId>, pieces: Vec<(PieceKey, Wanted)>) -> Waiting {
        Waiting::start(&self.starts, pieces, peers)
            .await
            .expect("the fetches run")
    }
}

fn list_item(doc_id: &str, block: Cid, root: ListRoot) -> (PieceKey, Wanted) {
    let key = PieceKey {
        doc_id: doc_id.to_string(),
        root: root.to_cid(),
        piece: None,
    };
    let item = Wanted {
        doc_id: doc_id.to_string(),
        block,
        root,
        piece: None,
    };
    (key, item)
}

fn piece_items(
    list: &PieceList,
    doc_id: &str,
    block: Cid,
    root: ListRoot,
) -> Vec<(PieceKey, Wanted)> {
    let mut out = Vec::new();
    let mut offset = 0u64;
    for entry in list.entries() {
        let start = offset;
        offset += entry.len() as u64;
        let hash = entry.hash();
        let key = PieceKey {
            doc_id: doc_id.to_string(),
            root: root.to_cid(),
            piece: Some(hash.to_cid()),
        };
        let item = Wanted {
            doc_id: doc_id.to_string(),
            block,
            root,
            piece: Some((hash, start..offset)),
        };
        out.push((key, item));
    }
    out
}

async fn root_of(harness: &Arc<Harness>, created: &Created) -> ListRoot {
    let block = stored_block(&harness.db, &created.audio_block).await;
    pieces_root_of(&block).expect("the value names its list")
}

async fn list_of(harness: &Arc<Harness>, root: ListRoot) -> PieceList {
    harness
        .db
        .piece_store()
        .get_list(root)
        .await
        .unwrap()
        .expect("the server holds the list")
}

async fn served_and_created(sdl: &str) -> (Arc<Harness>, Created) {
    let harness = Arc::new(harness_with(sdl, Some(OWNER), None).await);
    let created = create_as(
        &harness.db,
        sdl,
        "audio",
        &RequestContext::ambient(),
        "talk",
        &bytes(LARGE),
    )
    .await;
    harness.gate.allow(&created.doc_id).await;
    (harness, created)
}

async fn whole(rx: Waiting) {
    let end = timeout(PATIENCE * 20, rx.end())
        .await
        .expect("the read ends in time")
        .expect("the read sends its end");
    assert_eq!(end, End::Whole, "the read ends whole");
}

#[nuclei::test]
async fn a_value_comes_from_a_peer_whole() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let peer_a = peer("peer-a");

    let reader = reader(
        SDL,
        vec![(peer_a.clone(), Behaviour::Serves(harness.clone()))],
    )
    .await;
    let rx = reader
        .start(vec![peer_a.clone()], vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;

    let rx = reader
        .start(vec![peer_a], piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;

    let store = reader.db.piece_store();
    assert!(store.fetched_list(doc_id, root).await.unwrap());
    let held = store.get_list(root).await.unwrap().unwrap();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..held.total_len()).collect();
    assert!(store
        .unfetched(doc_id, &held, &all)
        .await
        .unwrap()
        .is_empty());
    for entry in held.entries() {
        let got = store.get(entry.hash()).await.unwrap().unwrap();
        let served = harness
            .db
            .piece_store()
            .get(entry.hash())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, served);
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
async fn the_next_peer_is_asked_when_one_refuses() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let refusing = peer("peer-refusing");
    let serving = peer("peer-serving");
    let reader = reader(
        SDL,
        vec![
            (refusing.clone(), Behaviour::Refuses),
            (serving.clone(), Behaviour::Serves(harness.clone())),
        ],
    )
    .await;
    let peers = vec![refusing, serving];
    let rx = reader
        .start(peers.clone(), vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = reader
        .start(peers, piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;
    assert!(reader
        .db
        .piece_store()
        .fetched_list(doc_id, root)
        .await
        .unwrap());
}

#[nuclei::test]
async fn the_next_peer_is_asked_when_one_is_silent() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let silent = peer("peer-silent");
    let serving = peer("peer-serving");
    let reader = reader(
        SDL,
        vec![
            (silent.clone(), Behaviour::Silent),
            (serving.clone(), Behaviour::Serves(harness.clone())),
        ],
    )
    .await;
    let peers = vec![silent, serving];
    let rx = reader
        .start(peers.clone(), vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = reader
        .start(peers, piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;
    assert!(reader
        .db
        .piece_store()
        .fetched_list(doc_id, root)
        .await
        .unwrap());
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.verify")]
async fn bad_bytes_are_not_stored_and_that_peer_is_not_asked_again() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let liar = peer("peer-liar");
    let serving = peer("peer-serving");

    // The liar's junk list is not stored, so the list is still missing.
    let alone = reader(SDL, vec![(liar.clone(), Behaviour::Lies)]).await;
    let rx = alone
        .start(vec![liar.clone()], vec![list_item(doc_id, block, root)])
        .await;
    let end = timeout(PATIENCE * 20, rx.end()).await.unwrap().unwrap();
    assert!(matches!(end, End::Unavailable(_)), "got {end:?}");
    assert!(!alone
        .db
        .piece_store()
        .fetched_list(doc_id, root)
        .await
        .unwrap());

    let reader = reader(
        SDL,
        vec![
            (liar.clone(), Behaviour::Lies),
            (serving.clone(), Behaviour::Serves(harness.clone())),
        ],
    )
    .await;
    let peers = vec![liar.clone(), serving];
    let rx = reader
        .start(peers.clone(), vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = reader
        .start(peers, piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;
    let store = reader.db.piece_store();
    let held = store.get_list(root).await.unwrap().unwrap();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..held.total_len()).collect();
    assert!(store
        .unfetched(doc_id, &held, &all)
        .await
        .unwrap()
        .is_empty());
    let from_liar = reader
        .link
        .asked()
        .into_iter()
        .filter(|(asked, _)| *asked == liar)
        .count();
    assert_eq!(from_liar, 1, "the liar is asked once and not again");
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.verify")]
async fn corrupt_piece_bytes_are_not_stored_and_another_peer_is_asked() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let liar = peer("peer-liar");
    let serving = peer("peer-serving");

    let alone = reader(
        SDL,
        vec![(liar.clone(), Behaviour::LiesAboutPieces(harness.clone()))],
    )
    .await;
    let rx = alone
        .start(vec![liar.clone()], vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = alone
        .start(vec![liar.clone()], piece_items(&list, doc_id, block, root))
        .await;
    let end = timeout(PATIENCE * 20, rx.end()).await.unwrap().unwrap();
    assert!(matches!(end, End::Unavailable(_)), "got {end:?}");
    let store = alone.db.piece_store();
    for entry in list.entries() {
        assert!(
            store.get(entry.hash()).await.unwrap().is_none(),
            "the piece {} is not held",
            entry.hash()
        );
    }

    let reader = reader(
        SDL,
        vec![
            (liar.clone(), Behaviour::LiesAboutPieces(harness.clone())),
            (serving.clone(), Behaviour::Serves(harness.clone())),
        ],
    )
    .await;
    let peers = vec![liar, serving];
    let rx = reader
        .start(peers.clone(), vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = reader
        .start(peers, piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;
    let store = reader.db.piece_store();
    let held = store.get_list(root).await.unwrap().unwrap();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..held.total_len()).collect();
    assert!(store
        .unfetched(doc_id, &held, &all)
        .await
        .unwrap()
        .is_empty());
}

#[nuclei::test]
async fn nobody_has_it() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let refusing = peer("peer-refusing");
    let reader = reader(SDL, vec![(refusing.clone(), Behaviour::Refuses)]).await;

    let rx = reader
        .start(vec![refusing], vec![list_item(doc_id, block, root)])
        .await;
    let end = timeout(PATIENCE * 20, rx.end()).await.unwrap().unwrap();
    assert!(matches!(end, End::Unavailable(_)), "got {end:?}");

    let rx = reader
        .start(Vec::new(), vec![list_item(doc_id, block, root)])
        .await;
    let end = timeout(PATIENCE * 20, rx.end()).await.unwrap().unwrap();
    assert!(matches!(end, End::Unavailable(_)), "got {end:?}");
    assert!(!reader
        .db
        .piece_store()
        .fetched_list(doc_id, root)
        .await
        .unwrap());
}

#[nuclei::test]
async fn a_piece_longer_than_one_reply_comes_in_windows() {
    let harness = Arc::new(harness_with(WINDOWS, Some(OWNER), None).await);
    let created = create_as(
        &harness.db,
        WINDOWS,
        "audio",
        &RequestContext::ambient(),
        "talk",
        &bytes(MIB),
    )
    .await;
    harness.gate.allow(&created.doc_id).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let serving = peer("peer-serving");
    let reader = reader(
        WINDOWS,
        vec![(serving.clone(), Behaviour::Serves(harness.clone()))],
    )
    .await;
    let rx = reader
        .start(vec![serving.clone()], vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let rx = reader
        .start(vec![serving], piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;
    let store = reader.db.piece_store();
    let held = store.get_list(root).await.unwrap().unwrap();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..held.total_len()).collect();
    assert!(store
        .unfetched(doc_id, &held, &all)
        .await
        .unwrap()
        .is_empty());
    let ranges = reader
        .link
        .asked()
        .into_iter()
        .filter(|(_, want)| matches!(want, Want::Stored { .. }))
        .count();
    assert!(
        ranges > 1,
        "a piece comes in more than one range, got {ranges}"
    );
    assert!(held
        .entries()
        .iter()
        .any(|entry| entry.len() as usize > CAP));
}

#[nuclei::test]
async fn a_caller_that_gave_up_frees_its_fetch() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let silent = peer("peer-silent");
    let serving = peer("peer-serving");
    let reader = reader(
        SDL,
        vec![
            (silent.clone(), Behaviour::Silent),
            (serving.clone(), Behaviour::Serves(harness.clone())),
        ],
    )
    .await;
    let pieces = piece_items(&list, doc_id, block, root);
    let first = pieces.first().unwrap().clone();
    let rx = reader.start(vec![silent], vec![first]).await;
    drop(rx);

    let mut everything = vec![list_item(doc_id, block, root)];
    everything.extend(pieces);
    let rx = reader.start(vec![serving], everything).await;
    whole(rx).await;
    let store = reader.db.piece_store();
    let held = store.get_list(root).await.unwrap().unwrap();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..held.total_len()).collect();
    assert!(store
        .unfetched(doc_id, &held, &all)
        .await
        .unwrap()
        .is_empty());
    for entry in held.entries() {
        assert!(
            store.has(entry.hash()).await.unwrap(),
            "the piece {} is held",
            entry.hash()
        );
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.cancel")]
async fn a_caller_that_gave_up_stops_its_fetch_though_nothing_else_happens() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let silent = peer("peer-silent");
    let hour = Duration::from_secs(3600);
    let reader = patient_reader(SDL, vec![(silent.clone(), Behaviour::Silent)], hour).await;
    let next = || timeout(PATIENCE * 20, reader.silent.recv_async());
    let list = list_item(&created.doc_id, created.audio_block, root);

    let rx = reader.start(vec![silent], vec![list]).await;
    let asked = next().await.expect("the silent peer is asked");
    assert_eq!(asked, Some(true));
    drop(rx);

    let dropped = next().await.expect("the request is dropped");
    assert_eq!(dropped, Some(false));
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
async fn the_only_peer_is_asked_again_when_its_link_was_lost() {
    let (harness, created) = served_and_created(SDL).await;
    let root = root_of(&harness, &created).await;
    let restarting = peer("peer-restarting");
    let behaviour = Behaviour::Restarts(harness.clone(), AtomicBool::new(false));
    let reader = reader(SDL, vec![(restarting.clone(), behaviour)]).await;
    let wanted = list_item(created.doc_id.as_str(), created.audio_block, root);
    let rx = reader.start(vec![restarting.clone()], vec![wanted]).await;
    whole(rx).await;
    let asked = vec![(restarting.clone(), Want::List), (restarting, Want::List)];
    assert_eq!(reader.link.asked(), asked);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.resume")]
#[mantra_macros::req_test("defra.piece.fetch.partial")]
async fn a_resumed_fetch_asks_only_for_what_is_missing() {
    let (harness, created) = served_and_created(FIXED).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let serving = peer("peer-serving");
    let reader = reader(
        FIXED,
        vec![(serving.clone(), Behaviour::Serves(harness.clone()))],
    )
    .await;
    let rx = reader
        .start(vec![serving.clone()], vec![list_item(doc_id, block, root)])
        .await;
    whole(rx).await;
    let items = piece_items(&list, doc_id, block, root);
    let rx = reader
        .start(vec![serving.clone()], items[..10].to_vec())
        .await;
    whole(rx).await;
    drop(reader.link.asked());

    let store = reader.db.piece_store();
    let all: Vec<std::ops::Range<u64>> = std::iter::once(0..list.total_len()).collect();
    let missing = store.unfetched(doc_id, &list, &all).await.unwrap();
    assert_eq!(missing.len(), 40);
    assert!(missing.iter().all(|place| *place >= 10));

    let rx = reader
        .start(
            vec![serving],
            missing.iter().map(|&place| items[place].clone()).collect(),
        )
        .await;
    whole(rx).await;

    let mut starts: Vec<u64> = reader
        .link
        .asked()
        .into_iter()
        .map(|(_, want)| match want {
            Want::Stored { start, .. } => start,
            Want::List => panic!("the list was asked for again"),
        })
        .collect();
    starts.sort();
    let expected: Vec<u64> = (10..50).map(|place| place * 4096).collect();
    assert_eq!(starts, expected);
    assert!(store
        .unfetched(doc_id, &list, &all)
        .await
        .unwrap()
        .is_empty());
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
async fn a_lost_link_repeats_only_the_request_it_cut() {
    let (harness, created) = served_and_created(FIXED).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let restarting = peer("peer-restarting");
    let behaviour = Behaviour::Restarts(harness.clone(), AtomicBool::new(false));
    let reader = reader(FIXED, vec![(restarting.clone(), behaviour)]).await;
    reader
        .db
        .piece_store()
        .put_list_for(doc_id, &list)
        .await
        .unwrap();
    let rx = reader
        .start(vec![restarting], piece_items(&list, doc_id, block, root))
        .await;
    whole(rx).await;

    let asked = reader.link.asked();
    assert!(asked
        .iter()
        .all(|(_, want)| matches!(want, Want::Stored { .. })));
    let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
    for (_, want) in asked {
        if let Want::Stored { start, .. } = want {
            *counts.entry(start).or_default() += 1;
        }
    }
    let repeated = counts
        .iter()
        .find(|(_, count)| **count == 2)
        .map(|(start, _)| *start)
        .expect("one request is repeated");
    let mut expected: BTreeMap<u64, usize> = (0..50).map(|place| (place * 4096, 1)).collect();
    expected.insert(repeated, 2);
    assert_eq!(counts, expected);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.piece.fetch.slow")]
async fn a_silent_peer_does_not_hold_back_what_another_peer_has() {
    let (harness, created) = served_and_created(FIXED).await;
    let root = root_of(&harness, &created).await;
    let list = list_of(&harness, root).await;
    let doc_id = created.doc_id.as_str();
    let block = created.audio_block;
    let items = piece_items(&list, doc_id, block, root);
    let fast = peer("peer-fast");
    let slow = peer("peer-slow");
    // The fast peer has 42 of the 50 pieces, so only the slow one can be asked for the last 8.
    let held = 42 * 4096;
    let reader = patient_reader(
        FIXED,
        vec![
            (fast.clone(), Behaviour::HoldsUpTo(harness.clone(), held)),
            (slow.clone(), Behaviour::Silent),
        ],
        Duration::from_secs(60),
    )
    .await;
    reader
        .db
        .piece_store()
        .put_list_for(doc_id, &list)
        .await
        .unwrap();

    let waits = reader
        .start(vec![fast.clone(), slow.clone()], items[42..].to_vec())
        .await;
    // The four fetches of this read are all at the slow peer.
    for _ in 0..4 {
        let asked = timeout(PATIENCE * 20, reader.silent.recv_async())
            .await
            .expect("the slow peer is asked");
        assert_eq!(asked, Some(true));
    }
    let rx = reader
        .start(vec![fast, slow.clone()], items[..42].to_vec())
        .await;
    whole(rx).await;

    let to_slow: Vec<u64> = reader
        .link
        .asked()
        .into_iter()
        .filter(|(asked, _)| *asked == slow)
        .map(|(_, want)| match want {
            Want::Stored { start, .. } => start,
            Want::List => panic!("the list was asked for"),
        })
        .collect();
    assert_eq!(to_slow.len(), 4);
    assert!(to_slow.iter().all(|start| *start >= held));
    // Still waiting: nothing the slow peer owes was given up.
    assert_eq!(reader.silent.try_recv(), None);
    drop(waits);
}
