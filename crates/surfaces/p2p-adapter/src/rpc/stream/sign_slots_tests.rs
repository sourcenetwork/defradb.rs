use super::*;

fn peer(number: usize) -> PeerId {
    PeerId::new(format!("peer {number}"))
}

fn running(slots: &SigningSlots) -> usize {
    slots.0.load().in_all
}

/// What a session past a limit is told, as over HTTP, and that its write did
/// not happen.
fn assert_full(refused: Result<SigningSlot, Failure>) {
    let failure = refused.err().expect("the place is refused");
    assert_eq!(failure.status, 503);
    assert_eq!(failure.message, "client signing capacity reached");
    assert_eq!(failure.outcome, Some(WriteOutcome::Aborted));
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_peer_holds_four_places_and_a_place_it_frees_serves_it_again() {
    let slots = SigningSlots::default();
    let mut held: Vec<_> = (0..PER_PEER)
        .map(|_| slots.take(&peer(1)).expect("a place"))
        .collect();
    assert_full(slots.take(&peer(1)));
    let other = slots.take(&peer(2)).expect("another peer has its own");
    held.pop();
    held.push(slots.take(&peer(1)).expect("a freed place serves again"));
    assert_full(slots.take(&peer(1)));
    drop((held, other));
    assert_eq!(running(&slots), 0);
    assert!(slots.0.load().by_peer.is_empty());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn all_peers_together_run_thirty_two_signing_sessions_and_a_freed_place_serves_again() {
    let slots = SigningSlots::default();
    let mut held = Vec::new();
    for number in 0..IN_ALL / PER_PEER {
        for _ in 0..PER_PEER {
            held.push(slots.take(&peer(number)).expect("a place"));
        }
    }
    assert_eq!(running(&slots), IN_ALL);
    assert_full(slots.take(&peer(IN_ALL)));
    held.pop();
    let served = slots.take(&peer(IN_ALL));
    assert!(
        served.is_ok(),
        "a freed place serves a peer that was refused"
    );
    drop((held, served));
    assert_eq!(running(&slots), 0);
    assert!(slots.0.load().by_peer.is_empty());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
fn a_session_refused_for_want_of_a_place_is_counted_as_a_refused_stream() {
    let slots = SigningSlots::default();
    let held: Vec<_> = (0..PER_PEER)
        .map(|_| slots.take(&peer(1)).expect("a place"))
        .collect();
    let before = telemetry::p2p_rpc_streams_refused_count();
    assert_full(slots.take(&peer(1)));
    assert_full(slots.take(&peer(1)));
    assert!(telemetry::p2p_rpc_streams_refused_count() >= before + 2);
    drop(held);
}
