//! The status a database reports, and the backoff a failing target waits.

use std::time::Duration;

use inputs::Jitter;

use super::backoff::{delay, full, FIRST};
use super::status::View;
use super::{Failing, Owed, Target};

#[path = "tests/crowd.rs"]
mod crowd;
#[path = "tests/handover.rs"]
mod handover;
#[path = "tests/lanes.rs"]
mod lanes;
#[path = "tests/passes.rs"]
mod passes;

fn target(kind: &'static str, id: u32) -> Target {
    Target {
        kind,
        collection_short_id: 1,
        id,
    }
}

/// The full wait doubles from the first one and stops at the cap.
#[test]
fn the_backoff_doubles_up_to_the_cap() {
    let cap = Duration::from_secs(5);
    let waits: Vec<_> = (1..=7).map(|failures| full(failures, cap)).collect();
    assert_eq!(waits[0], FIRST);
    assert_eq!(waits[1], FIRST * 2);
    assert_eq!(waits[4], FIRST * 16);
    assert_eq!(waits[5], cap);
    assert_eq!(waits[6], cap);
    assert_eq!(full(u32::MAX, cap), cap);
    assert_eq!(
        full(1, Duration::from_millis(10)),
        Duration::from_millis(10)
    );
}

/// A jittered wait lies between half the full wait and all of it.
#[test]
fn a_jittered_wait_stays_within_half_and_all_of_the_full_wait() {
    let jitter = Jitter::new(7);
    let cap = Duration::from_secs(5);
    for failures in 1..12 {
        let full = full(failures, cap);
        let wait = delay(failures, cap, &jitter);
        assert!(wait <= full && wait >= full / 2, "{wait:?} for {full:?}");
    }
}

/// A target asked for, one a pass is draining and one failing each count as
/// waiting under their own kind; a failing one carries its error.
#[test]
fn status_counts_asked_draining_and_failing_targets_per_kind() {
    let owed = Owed::default();
    owed.requests.request(target("a", 1));
    owed.board.publish(View {
        draining: vec![target("a", 2)],
        failing: vec![(target("b", 1), Some("broken".into()))],
        seen: vec![(target("b", 1), 3), (target("a", 2), 300)],
        stuck: Vec::new(),
    });

    let status = owed.status();

    let a = status.kind("a");
    assert_eq!((a.waiting, a.items, a.failing), (2, 300, false));
    let b = status.kind("b");
    assert_eq!((b.waiting, b.items, b.failing), (1, 3, true));
    assert_eq!(b.last_error.as_deref(), Some("broken"));
    assert_eq!(status.kind("c"), Default::default());
}

/// A target the requests and the board both name counts once.
#[test]
fn a_target_named_twice_waits_once() {
    let owed = Owed::default();
    owed.requests.request(target("a", 1));
    owed.board.publish(View {
        draining: vec![target("a", 1)],
        failing: vec![(target("a", 1), None)],
        seen: Vec::new(),
        stuck: Vec::new(),
    });

    assert_eq!(owed.status().kind("a").waiting, 1);
}

/// A target whose items fail names them; one whose whole turn failed does not.
#[test]
fn a_target_says_what_its_last_try_left_failing() {
    let owed = Owed::default();
    owed.board.publish(View {
        failing: vec![
            (target("a", 1), Some("refused".into())),
            (target("a", 2), Some("broken".into())),
        ],
        stuck: vec![(target("a", 1), vec![7])],
        ..View::default()
    });

    assert_eq!(
        owed.failing(target("a", 1)),
        Failing::Items(vec![7], Some("refused".into()))
    );
    assert_eq!(
        owed.failing(target("a", 2)),
        Failing::Target(Some("broken".into()))
    );
    assert_eq!(owed.failing(target("a", 3)), Failing::Nothing);
}
