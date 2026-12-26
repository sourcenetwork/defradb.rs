use super::*;

fn peer(number: usize) -> PeerId {
    PeerId::new(format!("peer {number}"))
}

fn running(places: &PeerPlaces) -> usize {
    places.running.load().in_all
}

#[test]
fn a_peer_holds_its_places_and_a_place_it_frees_serves_it_again() {
    let places = PeerPlaces::new(3, 100);
    let mut held: Vec<_> = (0..3)
        .map(|_| places.take(&peer(1)).expect("a place"))
        .collect();
    assert!(places.take(&peer(1)).is_none());
    let other = places.take(&peer(2)).expect("another peer has its own");
    held.pop();
    held.push(places.take(&peer(1)).expect("a freed place serves again"));
    assert!(places.take(&peer(1)).is_none());
    drop((held, other));
    assert_eq!(running(&places), 0);
    assert!(places.running.load().by_peer.is_empty());
}

#[test]
fn all_peers_together_hold_their_places_and_a_freed_place_serves_a_refused_peer() {
    let places = PeerPlaces::new(2, 6);
    let mut held = Vec::new();
    for number in 0..3 {
        for _ in 0..2 {
            held.push(places.take(&peer(number)).expect("a place"));
        }
    }
    assert_eq!(running(&places), 6);
    assert!(places.take(&peer(9)).is_none());
    held.pop();
    let served = places.take(&peer(9));
    assert!(served.is_some());
    drop((held, served));
    assert_eq!(running(&places), 0);
    assert!(places.running.load().by_peer.is_empty());
}

#[test]
fn peers_racing_for_places_never_pass_the_bound() {
    let places = PeerPlaces::new(4, 100);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let held: Vec<_> = (0..16).filter_map(|_| places.take(&peer(1))).collect();
                assert!(running(&places) <= 4);
                drop(held);
            });
        }
    });
    assert_eq!(running(&places), 0);
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.settings")]
fn a_limit_of_nothing_admits_no_one() {
    let places = PeerPlaces::new(0, 8);
    assert!(places.take(&peer(1)).is_none());
    assert_eq!(running(&places), 0);
    assert!(PeerPlaces::new(4, 0).take(&peer(1)).is_none());
}
