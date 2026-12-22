//! At most one build of a view runs and at most one waits behind it.

use views::queue::{BuildQueue, Entry};

#[test]
fn a_request_runs_queues_the_follow_up_or_joins_it() {
    let queue = BuildQueue::new();
    let Entry::Run(running) = queue.enter("a") else {
        panic!("nothing ran, so the first request runs");
    };
    let Entry::FollowUp(follow_up) = queue.enter("a") else {
        panic!("a build runs, so the second request queues the follow-up");
    };
    let Entry::Join(joined) = queue.enter("a") else {
        panic!("a follow-up waits, so the third request joins it");
    };
    assert!(std::sync::Arc::ptr_eq(
        &joined,
        &Entry::FollowUp(follow_up).ticket()
    ));
    assert!(
        matches!(queue.enter("b"), Entry::Run(_)),
        "views queue apart"
    );
    running.finish(Ok(()));
}

#[test]
fn a_dropped_turn_ends_its_build_and_frees_the_view() {
    let queue = BuildQueue::new();
    let entry = queue.enter("c");
    let ticket = entry.ticket();
    drop(entry);
    assert!(!queue.is_busy("c"));
    assert!(matches!(queue.enter("c"), Entry::Run(_)));
    drop(ticket);
}

#[test]
fn the_queued_follow_up_stays_joinable_after_the_running_build_ends() {
    let queue = BuildQueue::new();
    let Entry::Run(running) = queue.enter("d") else {
        panic!("nothing ran");
    };
    let follow_up = queue.enter("d");
    running.finish(Err("failed".into()));
    assert!(matches!(queue.enter("d"), Entry::Join(_)));
    drop(follow_up);
    assert!(!queue.is_busy("d"));
}
