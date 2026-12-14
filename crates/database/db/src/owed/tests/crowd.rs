//! A target that moves between the router and its lane is always in one of
//! them, and no status read misses it (`proofs/tla/OwedHandover.tla`).

use std::sync::atomic::Ordering;

use super::super::status::View;
use super::super::{Crowd, Requests, Target};
use super::target;

const KIND: &str = "moved";

fn the_target() -> Target {
    target(KIND, 1)
}

fn waiting(crowd: &Crowd) -> usize {
    crowd.status().kind(KIND).waiting
}

fn ask(requests: &Requests) {
    requests.request(the_target());
}

/// The lane's pass takes what it was asked, does it and waits again.
fn drains(crowd: &Crowd) {
    let lane = crowd.lanes.get(&the_target()).unwrap().owed;
    lane.requests.take(|taken| {
        lane.board.publish(View {
            draining: taken.iter().copied().collect(),
            ..View::default()
        })
    });
    lane.board.publish(View::default());
}

/// What a step does to the crowd around a read.
trait Moves: Fn() {}

impl<F> Moves for F where F: Fn() {}

/// What a read answers that meets one of `moves` after each place it looks
/// at, and how many places it looked at.
fn read_that_meets(crowd: &Crowd, moves: &[&dyn Moves]) -> (usize, usize) {
    let mut places = 0;
    let status = crowd.status_at(|| {
        if let Some(happen) = moves.get(places) {
            happen();
        }
        places += 1;
    });
    (status.kind(KIND).waiting, places)
}

fn nothing() {}

/// The request leaves the router only once its lane has it.
#[test]
fn a_request_waits_at_every_step_of_its_handover() {
    let crowd = Crowd::default();
    ask(&crowd.requests);
    crowd.add(the_target());

    crowd.hand_over(the_target(), |lane| {
        assert_eq!(waiting(&crowd), 1, "before the lane has it");
        ask(lane);
        assert!(!crowd.requests.is_empty(), "while the router has it");
    });

    assert!(crowd.requests.is_empty());
    assert_eq!(waiting(&crowd), 1, "once the lane has it");
}

/// What a lane that ended was asked is back with the router before it goes.
#[test]
fn a_request_waits_at_every_step_of_its_return() {
    let crowd = Crowd::default();
    ask(&crowd.add(the_target()).requests);

    let mut asked = false;
    crowd.end(the_target(), |router| {
        asked = true;
        assert_eq!(waiting(&crowd), 1, "before the router has it");
        ask(router);
        assert!(crowd.has(the_target()), "while the lane has it");
    });

    assert!(asked);
    assert!(!crowd.has(the_target()));
    assert_eq!(waiting(&crowd), 1, "once the router has it");
}

/// A request that reaches the lane while it gives one back is not lost with it.
#[test]
fn a_request_that_meets_a_return_goes_back_with_it() {
    let crowd = Crowd::default();
    let lane = crowd.add(the_target());
    ask(&lane.requests);

    crowd.end(the_target(), |router| {
        ask(router);
        ask(&lane.requests);
    });

    assert_eq!(crowd.requests.asked(), [the_target()]);
}

#[test]
fn a_lane_that_was_asked_nothing_asks_the_router_nothing() {
    let crowd = Crowd::default();
    crowd.add(the_target());

    crowd.end(the_target(), ask);

    assert!(crowd.requests.is_empty());
    assert!(!crowd.has(the_target()));
}

/// The router opens a lane behind the read, and the read does not start again.
#[test]
fn a_read_that_met_a_new_lane_counts_its_target_at_once() {
    let crowd = Crowd::default();
    ask(&crowd.requests);

    let opens = || {
        crowd.add(the_target());
        crowd.hand_over(the_target(), ask);
    };

    assert_eq!(read_that_meets(&crowd, &[&opens]), (1, 3));
}

/// A lane the read already looked at gets the request, and the read does not
/// start again, however often that happens.
#[test]
fn a_read_that_met_handovers_counts_their_target_at_once() {
    let crowd = Crowd::default();
    crowd.add(the_target());
    ask(&crowd.requests);
    let hands_over = || crowd.hand_over(the_target(), ask);
    let again = || {
        drains(&crowd);
        ask(&crowd.requests);
        crowd.hand_over(the_target(), ask);
    };

    let read = read_that_meets(&crowd, &[&hands_over, &again, &again]);

    assert_eq!(read, (1, 3));
}

/// The lane does what it was asked, while a write asks the router again.
#[test]
fn a_read_that_met_a_turn_and_a_new_request_finds_one_of_them() {
    let crowd = Crowd::default();
    ask(&crowd.add(the_target()).requests);
    let moves = || {
        ask(&crowd.requests);
        drains(&crowd);
    };

    assert_eq!(read_that_meets(&crowd, &[&moves]).0, 1);
}

/// The request goes to a lane that ends, and back, around the read.
#[test]
fn a_read_that_met_a_return_starts_again() {
    let crowd = Crowd::default();
    crowd.add(the_target());
    ask(&crowd.requests);
    let hands_over = || crowd.hand_over(the_target(), ask);
    let ends = || crowd.end(the_target(), ask);

    let read = read_that_meets(&crowd, &[&hands_over, &ends]);

    assert_eq!(read, (1, 6));
}

/// The reads hear of a return before the lane goes.
#[test]
fn a_read_that_met_a_return_before_its_lane_is_gone_starts_again() {
    let crowd = Crowd::default();
    ask(&crowd.add(the_target()).requests);
    let gives_back = || crowd.give_back(the_target(), ask);

    let read = read_that_meets(&crowd, &[&nothing, &nothing, &gives_back]);

    assert_eq!(read, (1, 6));
}

/// A read that starts in the middle of a handover finds the request in the
/// lane, or the number that is higher than the one it noted.
#[test]
fn a_handover_is_numbered_once_the_lane_has_it_and_before_the_router_drops_it() {
    let crowd = Crowd::default();
    ask(&crowd.requests);
    crowd.add(the_target());
    let mut before = None;

    crowd.give(the_target(), |lane| {
        before = Some(crowd.moves.handed.load(Ordering::SeqCst));
        ask(lane);
    });

    let lane = crowd.lanes.get(&the_target()).unwrap();
    assert!(lane.handed.load(Ordering::SeqCst) > before.unwrap());
    assert_eq!(crowd.requests.asked(), [the_target()]);
}

/// A target already done and not asked for again does not wait.
#[test]
fn a_read_counts_no_target_handed_over_before_it() {
    let crowd = Crowd::default();
    ask(&crowd.requests);
    crowd.add(the_target());
    crowd.hand_over(the_target(), ask);
    drains(&crowd);

    assert_eq!(waiting(&crowd), 0);
}
