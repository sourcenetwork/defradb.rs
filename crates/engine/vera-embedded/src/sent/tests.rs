use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::*;

#[derive(Clone, Default)]
struct Node(Arc<AtomicBool>);

impl Node {
    fn stop(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Stops for Node {
    fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[test]
fn a_submission_is_answered_as_stopped_once_the_node_that_took_it_stopped() {
    let (old, new) = (Node::default(), Node::default());
    let sent = Sent::new();
    sent.record("0xABCD", &old);
    sent.record("0x01", &new);
    assert!(!sent.taken_by_stopped("0xabcd"), "its node still runs");
    old.stop();
    assert!(
        sent.taken_by_stopped("0xabcd"),
        "the ID is read in any case"
    );
    assert!(!sent.taken_by_stopped("0xabcd"), "it was answered once");
    assert!(!sent.taken_by_stopped("0x01"), "the new node runs");
    assert!(
        !sent.taken_by_stopped("0x02"),
        "an unknown submission waits on"
    );
}

#[test]
fn a_submission_whose_receipt_came_is_forgotten() {
    let node = Node::default();
    let sent = Sent::new();
    sent.record("0x01", &node);
    sent.forget("0x01");
    node.stop();
    assert!(!sent.taken_by_stopped("0x01"));
}

#[test]
fn the_record_keeps_the_newest_submissions_and_a_close_forgets_them() {
    let (old, new) = (Node::default(), Node::default());
    let sent = Sent::new();
    sent.record("0x00", &old);
    for submission in 1..=KEPT {
        sent.record(&format!("{submission:#x}"), &new);
    }
    assert_eq!(sent.len(), KEPT);
    old.stop();
    assert!(!sent.taken_by_stopped("0x00"), "the oldest was dropped");
    sent.record("0x1", &old);
    assert_eq!(sent.len(), KEPT, "a submission sent again is kept once");
    assert!(sent.taken_by_stopped("0x1"));
    sent.clear();
    assert_eq!(sent.len(), 0);
}
