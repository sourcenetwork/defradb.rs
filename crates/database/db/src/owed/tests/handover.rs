//! A target with work is always in the requests or on the board, and a status
//! read never misses it between the two (`proofs/tla/OwedStatus.tla`).

use rapidhash::RapidHashSet;

use super::super::status::View;
use super::super::{Owed, Target};
use super::target;

const KIND: &str = "handed";

fn waiting(owed: &Owed) -> usize {
    owed.status().kind(KIND).waiting
}

fn shows_target() -> View {
    View {
        draining: vec![target(KIND, 1)],
        ..View::default()
    }
}

/// The requests leave the set only once the board shows them.
#[test]
fn a_taken_request_waits_at_every_step_of_the_take() {
    let owed = Owed::default();
    owed.requests.request(target(KIND, 1));

    let taken = owed.requests.take(|targets: &RapidHashSet<Target>| {
        assert!(targets.contains(&target(KIND, 1)));
        assert_eq!(waiting(&owed), 1, "before the board shows it");
        owed.board.publish(shows_target());
    });

    assert_eq!(taken.len(), 1);
    assert_eq!(waiting(&owed), 1, "once the take is over");
    assert!(owed.requests.is_empty());
}

/// A pass that takes the request in the middle of a read makes it start again.
#[test]
fn a_read_that_met_a_take_starts_again() {
    let owed = Owed::default();
    owed.requests.request(target(KIND, 1));
    let mut reads = 0;

    let (view, asked) = owed.board.with(|| {
        reads += 1;
        if reads == 1 {
            owed.requests
                .take(|_: &RapidHashSet<Target>| owed.board.publish(shows_target()));
        }
        owed.requests.asked()
    });

    assert_eq!(asked, []);
    assert_eq!(view.draining, [target(KIND, 1)]);
    assert_eq!(reads, 2);
}

/// A turn that asks again and takes the target off the board in the middle of
/// a read makes it start again.
#[test]
fn a_read_that_met_a_requeue_starts_again() {
    let owed = Owed::default();
    owed.board.publish(shows_target());
    let mut reads = 0;

    let (view, asked) = owed.board.with(|| {
        reads += 1;
        let asked = owed.requests.asked();
        if reads == 1 {
            owed.requests.request(target(KIND, 1));
            owed.board.publish(View::default());
        }
        asked
    });

    assert_eq!(view.draining, []);
    assert_eq!(asked, [target(KIND, 1)]);
}
