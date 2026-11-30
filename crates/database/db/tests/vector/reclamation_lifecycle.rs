use std::borrow::Cow;

use super::super::cache::Codes;
use super::{CodeCaches, REFUSED_CODES};
use crate::index::vector::budget::MemoryBudget;
use crate::index::vector::store::NodeId;

#[test]
fn a_pinned_table_keeps_its_charge() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    let mut codes = Codes::default();
    codes.insert(NodeId(1), &[1, 2]).unwrap();
    cold.replace(1, codes);

    cold.search().unwrap().finish(0);
    for _ in 0..7 {
        hot.search().unwrap().finish(1);
    }
    assert!(cold.contains(NodeId(1)));

    let read = cold.loaded.load().clone();
    let held = budget.used();
    let remainder = budget.charge(budget.limit() - held).unwrap();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                hot.search().unwrap().finish(1);
                assert!(!cold.contains(NodeId(1)));
                assert!(budget.charge(1).is_none());
            })
            .join()
            .unwrap();
    });

    assert!(cold.is_current(1));
    assert_eq!(budget.used(), budget.limit());
    drop(read);
    kovan::flush();
    assert_eq!(budget.used(), remainder.bytes());
}

#[test]
fn refresh_and_drop_do_not_publish_stale_tables() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    let mut reload = cold.begin_reload(1).unwrap();
    let _ = reload.insert(NodeId(1), &[1, 2]).unwrap();

    for _ in 0..16 {
        hot.search().unwrap().finish(REFUSED_CODES);
    }
    reload.finish();
    assert!(cold.contains(NodeId(1)));

    let mut stale = cold.begin_reload(2).unwrap();
    let _ = stale.insert(NodeId(2), &[3, 4]).unwrap();
    caches.evict(1, 1);
    stale.finish();
    assert!(!cold.contains(NodeId(2)));
    assert!(cold.begin_reload(3).is_none());
    assert!(cold.search().is_none());
    cold.insert(NodeId(2), vec![3, 4]);
    assert!(!cold.contains(NodeId(2)));
    assert_eq!(caches.len(), 1);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_miss_from_an_older_snapshot_does_not_fill_a_reclaimed_table() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let cold = caches.get(1, 1);
    let mut codes = Codes::default();
    codes.insert(NodeId(1), &[3, 4]).unwrap();
    cold.replace(2, codes);

    assert_eq!(cold.get_at(NodeId(1), Some(1)), None);
    assert!(cold.reclaim(0));
    assert!(cold.insert_at(NodeId(1), Cow::Borrowed(&[1, 2]), Some(1)));
    assert_eq!(cold.get_at(NodeId(1), Some(2)), None);
    assert!(cold.insert_at(NodeId(1), Cow::Borrowed(&[3, 4]), Some(2)));
    assert_eq!(cold.get_at(NodeId(1), Some(2)), Some(vec![3, 4]));
}

#[test]
fn regularly_searched_indexes_keep_their_codes_under_pressure() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let left = caches.get(1, 1);
    let right = caches.get(2, 1);
    let id = NodeId(1);
    left.insert(id, vec![1, 2]);
    right.insert(id, vec![3, 4]);

    for _ in 0..16 {
        left.search().unwrap().finish(REFUSED_CODES);
        right.search().unwrap().finish(REFUSED_CODES);
    }
    assert_eq!(left.get(id), Some(vec![1, 2]));
    assert_eq!(right.get(id), Some(vec![3, 4]));
}
