use cid::Cid;

use super::{End, FetchId, Limits, Outcome, PieceFetches, PieceKey, ReadId, Step};
use crate::transport::PeerId;

type Fetches = PieceFetches<u8>;
/// A request sent: its fetch, the peer and the piece.
type Sent = (FetchId, String, u8);

fn cid(n: u8) -> Cid {
    let digest = cid::multihash::Multihash::wrap(0x1e, &[n; 32]).expect("a 32 byte digest");
    Cid::new_v1(0x55, digest)
}

fn key(doc: &str, piece: u8) -> PieceKey {
    PieceKey {
        doc_id: doc.to_string(),
        root: cid(200),
        piece: Some(cid(piece)),
    }
}

fn peer(name: &str) -> PeerId {
    PeerId::new(name.to_string())
}

fn wants(doc: &str, pieces: std::ops::Range<u8>) -> Vec<(PieceKey, u8)> {
    pieces.map(|piece| (key(doc, piece), piece)).collect()
}

fn with_peers(node: usize, read: usize, peers: &[&str]) -> Fetches {
    let mut fetches = Fetches::new(Limits { node, read });
    fetches.set_peers(peers.iter().map(|name| peer(name)).collect());
    fetches
}

fn steps(fetches: &mut Fetches) -> Vec<Step<u8>> {
    std::iter::from_fn(|| fetches.next_step()).collect()
}

/// The requests sent, and every other step.
fn sent(fetches: &mut Fetches) -> (Vec<Sent>, Vec<Step<u8>>) {
    let mut sent = Vec::new();
    let mut other = Vec::new();
    for step in steps(fetches) {
        match step {
            Step::Send {
                fetch,
                peer,
                request,
            } => {
                sent.push((fetch, peer.as_str().to_string(), request));
            }
            step => other.push(step),
        }
    }
    (sent, other)
}

fn ended(read: ReadId, end: End) -> Step<u8> {
    Step::Ended { read, end }
}

#[test]
fn a_read_of_nothing_is_whole() {
    let mut fetches = with_peers(64, 4, &[]);
    let read = fetches.start(Vec::new());
    assert_eq!(steps(&mut fetches), vec![ended(read, End::Whole)]);
}

#[test]
fn a_read_ends_whole_after_its_last_piece() {
    let mut fetches = with_peers(64, 4, &["a"]);
    let read = fetches.start(wants("doc", 0..2));
    let (requests, _) = sent(&mut fetches);
    assert_eq!(requests.iter().map(|r| r.2).collect::<Vec<_>>(), vec![0, 1]);
    fetches.finished(requests[0].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![]);
    fetches.finished(requests[1].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![ended(read, End::Whole)]);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.cancel")]
fn a_read_sends_no_more_than_its_share() {
    let mut fetches = with_peers(64, 4, &["a", "b"]);
    fetches.start(wants("doc", 0..10));
    let (first, _) = sent(&mut fetches);
    assert_eq!(first.len(), 4);
    assert_eq!(first.iter().filter(|r| r.1 == "a").count(), 2);
    fetches.finished(first[0].0, Outcome::Stored);
    let (next, _) = sent(&mut fetches);
    assert_eq!(next.iter().map(|r| r.2).collect::<Vec<_>>(), vec![4]);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.cancel")]
fn the_node_limit_holds_over_all_reads_and_the_oldest_goes_first() {
    let mut fetches = with_peers(3, 2, &["a"]);
    fetches.start(wants("one", 0..4));
    fetches.start(wants("two", 10..14));
    let (first, _) = sent(&mut fetches);
    assert_eq!(
        first.iter().map(|r| r.2).collect::<Vec<_>>(),
        vec![0, 1, 10]
    );
    fetches.finished(first[2].0, Outcome::Stored);
    let (next, _) = sent(&mut fetches);
    assert_eq!(next.iter().map(|r| r.2).collect::<Vec<_>>(), vec![11]);
}

#[test]
fn two_reads_share_the_fetch_of_one_piece() {
    let mut fetches = with_peers(64, 4, &["a"]);
    let one = fetches.start(wants("doc", 0..1));
    let two = fetches.start(wants("doc", 0..1));
    let (requests, _) = sent(&mut fetches);
    assert_eq!(requests.len(), 1);
    fetches.finished(requests[0].0, Outcome::Stored);
    assert_eq!(
        steps(&mut fetches),
        vec![ended(one, End::Whole), ended(two, End::Whole)]
    );
}

#[test]
fn equal_bytes_of_another_document_are_fetched_for_themselves() {
    let mut fetches = with_peers(64, 4, &["a"]);
    fetches.start(wants("one", 0..1));
    fetches.start(wants("two", 0..1));
    assert_eq!(sent(&mut fetches).0.len(), 2);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_failed_piece_goes_to_another_peer_and_ends_when_none_is_left() {
    let mut fetches = with_peers(64, 4, &["a", "b"]);
    let read = fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    assert_eq!(first[0].1, "a");
    fetches.finished(first[0].0, Outcome::Failed);
    let (second, _) = sent(&mut fetches);
    assert_eq!(second[0].1, "b");
    fetches.finished(second[0].0, Outcome::Failed);
    assert_eq!(
        steps(&mut fetches),
        vec![ended(read, End::Unavailable(key("doc", 0)))]
    );
}

#[test]
fn a_later_read_may_ask_a_peer_that_failed_before() {
    let mut fetches = with_peers(64, 4, &["a"]);
    fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    fetches.finished(first[0].0, Outcome::Failed);
    steps(&mut fetches);
    fetches.start(wants("doc", 0..1));
    assert_eq!(sent(&mut fetches).0.len(), 1);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.liar")]
fn a_peer_that_sent_bad_bytes_is_asked_for_nothing_again() {
    let mut fetches = with_peers(1, 4, &["a", "b"]);
    fetches.start(wants("doc", 0..2));
    let (first, _) = sent(&mut fetches);
    assert_eq!(first[0].1, "a");
    fetches.finished(first[0].0, Outcome::BadBytes);
    let (second, _) = sent(&mut fetches);
    assert_eq!((second[0].1.as_str(), second[0].2), ("b", 0));
    fetches.finished(second[0].0, Outcome::Stored);
    let (third, _) = sent(&mut fetches);
    assert_eq!((third[0].1.as_str(), third[0].2), ("b", 1));

    let mut alone = with_peers(64, 4, &["a"]);
    alone.start(wants("doc", 0..1));
    let (first, _) = sent(&mut alone);
    alone.finished(first[0].0, Outcome::BadBytes);
    steps(&mut alone);
    let later = alone.start(wants("other", 5..6));
    assert_eq!(
        steps(&mut alone),
        vec![ended(later, End::Unavailable(key("other", 5)))]
    );
}

#[test]
fn the_peers_that_sent_bad_bytes_are_remembered_up_to_a_bound() {
    let mut fetches = with_peers(1, 4, &["a"]);
    for number in 0..super::state::MAX_BAD_PEERS + 10 {
        fetches.remember_bad(peer(&format!("bad-{number}")));
    }
    assert_eq!(fetches.bad_peers.len(), super::state::MAX_BAD_PEERS);
}

#[test]
fn a_read_without_peers_is_unavailable_even_when_no_slot_is_free() {
    let mut fetches = with_peers(1, 1, &["a"]);
    fetches.start(wants("one", 0..1));
    steps(&mut fetches);
    fetches.set_peers(Vec::new());
    let read = fetches.start(wants("two", 1..2));
    assert_eq!(
        steps(&mut fetches),
        vec![ended(read, End::Unavailable(key("two", 1)))]
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.cancel")]
fn a_cancelled_read_drops_only_what_nobody_else_needs() {
    let mut fetches = with_peers(64, 4, &["a"]);
    let one = fetches.start(wants("doc", 0..2));
    let two = fetches.start(wants("doc", 1..2));
    let (requests, _) = sent(&mut fetches);
    assert_eq!(requests.len(), 2);
    fetches.cancel(one);
    assert_eq!(steps(&mut fetches), vec![Step::Abort(requests[0].0)]);
    fetches.finished(requests[0].0, Outcome::Failed);
    fetches.finished(requests[1].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![ended(two, End::Whole)]);
}

#[test]
fn a_queued_piece_passes_to_the_read_that_still_needs_it() {
    let mut fetches = with_peers(1, 1, &["a"]);
    let one = fetches.start(wants("doc", 0..2));
    let two = fetches.start(wants("doc", 1..2));
    let (requests, _) = sent(&mut fetches);
    assert_eq!(requests.len(), 1);
    fetches.cancel(one);
    let (next, other) = sent(&mut fetches);
    assert_eq!(other, vec![Step::Abort(requests[0].0)]);
    assert_eq!(next.iter().map(|r| r.2).collect::<Vec<_>>(), vec![1]);
    fetches.finished(next[0].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![ended(two, End::Whole)]);
}

#[test]
fn a_fetch_passed_on_counts_against_its_new_read() {
    let mut fetches = with_peers(64, 1, &["a"]);
    let one = fetches.start(wants("doc", 0..1));
    fetches.start(wants("doc", 0..3));
    let (requests, _) = sent(&mut fetches);
    assert_eq!(requests.iter().map(|r| r.2).collect::<Vec<_>>(), vec![0, 1]);
    fetches.cancel(one);
    fetches.finished(requests[1].0, Outcome::Stored);
    assert_eq!(sent(&mut fetches).0.len(), 0);
    fetches.finished(requests[0].0, Outcome::Stored);
    assert_eq!(sent(&mut fetches).0.len(), 1);
}

#[test]
fn a_store_error_ends_every_read_of_the_piece_and_blames_no_peer() {
    let mut fetches = with_peers(64, 4, &["a"]);
    let one = fetches.start(wants("doc", 0..2));
    let two = fetches.start(wants("doc", 0..1));
    let (requests, _) = sent(&mut fetches);
    fetches.finished(requests[0].0, Outcome::NotStored("disk full".to_string()));
    let got = steps(&mut fetches);
    assert_eq!(got.len(), 3);
    assert!(got.contains(&Step::Abort(requests[1].0)));
    assert!(got.contains(&ended(one, End::NotStored("disk full".to_string()))));
    assert!(got.contains(&ended(two, End::NotStored("disk full".to_string()))));
    fetches.start(wants("doc", 0..1));
    assert_eq!(sent(&mut fetches).0.len(), 1);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.holders")]
fn the_peer_that_delivered_a_piece_of_the_value_is_asked_first() {
    let mut fetches = with_peers(64, 4, &["a", "b"]);
    fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    fetches.finished(first[0].0, Outcome::Failed);
    let (second, _) = sent(&mut fetches);
    fetches.finished(second[0].0, Outcome::Stored);
    steps(&mut fetches);
    fetches.start(wants("doc", 1..2));
    assert_eq!(sent(&mut fetches).0[0].1, "b");
}

#[test]
fn a_new_peer_serves_a_queued_piece() {
    let mut fetches = with_peers(1, 4, &["a"]);
    let read = fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    fetches.set_peers(vec![peer("a"), peer("b")]);
    fetches.finished(first[0].0, Outcome::Failed);
    let (second, _) = sent(&mut fetches);
    assert_eq!(second[0].1, "b");
    fetches.finished(second[0].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![ended(read, End::Whole)]);
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_peer_whose_link_was_lost_is_asked_once_more() {
    let mut fetches = with_peers(64, 4, &["a"]);
    let read = fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    fetches.finished(first[0].0, Outcome::Lost);
    let (again, other) = sent(&mut fetches);
    assert_eq!((again.len(), again[0].1.as_str(), other), (1, "a", vec![]));
    fetches.finished(again[0].0, Outcome::Lost);
    assert_eq!(
        steps(&mut fetches),
        vec![ended(read, End::Unavailable(key("doc", 0)))]
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.fetch.retry")]
fn a_lost_peer_is_asked_after_every_other() {
    let mut fetches = with_peers(64, 4, &["a", "b"]);
    let read = fetches.start(wants("doc", 0..1));
    let (first, _) = sent(&mut fetches);
    assert_eq!(first[0].1, "a");
    fetches.finished(first[0].0, Outcome::Lost);
    let (second, _) = sent(&mut fetches);
    assert_eq!(second[0].1, "b");
    fetches.finished(second[0].0, Outcome::Failed);
    let (third, _) = sent(&mut fetches);
    assert_eq!(third[0].1, "a");
    fetches.finished(third[0].0, Outcome::Stored);
    assert_eq!(steps(&mut fetches), vec![ended(read, End::Whole)]);
}
