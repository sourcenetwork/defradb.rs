use std::sync::Arc;

use super::super::cache::{CodeCache, Codes};
use super::super::codec::Version;
use super::super::pending_cache::{Copy, Segment, Tag};
use super::{CodeCaches, IDLE_SEARCHES, REFUSED_CODES};
use crate::index::vector::budget::MemoryBudget;
use crate::index::vector::store::NodeId;

const ID: NodeId = NodeId(1);

/// `generation` of the one training these caches stand for.
fn version(generation: u64) -> Version {
    Version {
        epoch: 0,
        training: None,
        generation,
    }
}

/// Loads one code as `generation`'s whole table.
fn load(cache: &CodeCache, generation: u64) {
    let mut codes = Codes::default();
    codes.insert(ID, &[1, 2], None).unwrap();
    cache.replace(version(generation), codes);
}

/// One search that the budget refused `REFUSED_CODES` codes.
fn search_under_pressure(cache: &CodeCache) {
    cache.search().unwrap().finish(REFUSED_CODES);
}

#[test]
fn a_pinned_table_keeps_its_charge_and_a_reload_takes_room_again() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    load(&cold, 1);
    let held = cold.resident_bytes();
    assert_eq!(budget.used(), held);

    cold.search().unwrap().finish(0);
    for _ in 0..IDLE_SEARCHES - 1 {
        hot.search().unwrap().finish(1);
    }
    assert!(cold.contains(ID));

    let read = cold.loaded.load().clone();
    let remainder = budget.charge(budget.limit() - held).unwrap();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                hot.search().unwrap().finish(1);
                assert!(!cold.contains(ID));
                assert_eq!(cold.resident_bytes(), 0);
                assert!(budget.charge(1).is_none());
            })
            .join()
            .unwrap();
    });

    assert!(cold.is_current(version(1)));
    assert_eq!(budget.used(), budget.limit());
    drop(read);
    kovan::flush();
    assert_eq!(budget.used(), remainder.bytes());
    drop(remainder);

    let mut reload = cold.begin_reload(version(2)).unwrap();
    assert!(reload.insert(ID, &[1, 2], None).unwrap().is_continue());
    reload.finish();
    assert!(cold.contains(ID));
    assert_eq!(cold.resident_bytes(), held);
    assert_eq!(budget.used(), held);
}

#[test]
fn a_reclaimed_index_is_refused_the_room_another_took() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    load(&cold, 1);
    cold.search().unwrap().finish(0);
    for _ in 0..IDLE_SEARCHES {
        search_under_pressure(&hot);
    }
    kovan::flush();
    assert_eq!(budget.used(), 0);

    let taken = budget.charge(budget.limit()).unwrap();
    let mut reload = cold.begin_reload(version(2)).unwrap();
    assert!(reload.insert(ID, &[1, 2], None).unwrap().is_break());
    reload.finish();
    cold.insert_at(ID, (vec![1, 2], None), None);
    assert!(!cold.contains(ID));
    assert_eq!(budget.used(), taken.bytes());
}

#[test]
fn refresh_and_drop_do_not_publish_stale_tables() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    let mut reload = cold.begin_reload(version(1)).unwrap();
    let _ = reload.insert(ID, &[1, 2], None).unwrap();

    for _ in 0..2 * IDLE_SEARCHES {
        search_under_pressure(&hot);
    }
    reload.finish();
    assert!(cold.contains(ID));

    let mut stale = cold.begin_reload(version(2)).unwrap();
    let _ = stale.insert(NodeId(2), &[3, 4], None).unwrap();
    caches.evict(1, 1);
    stale.finish();
    assert!(!cold.contains(NodeId(2)));
    assert!(cold.begin_reload(version(3)).is_none());
    assert!(cold.search().is_none());
    cold.insert_at(NodeId(2), (vec![3, 4], None), None);
    assert!(!cold.contains(NodeId(2)));
    assert_eq!(caches.len(), 1);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_dropped_index_is_not_reclaimed_and_reclaims_nothing() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let dropped = caches.get(1, 1);
    let kept = caches.get(2, 1);
    load(&kept, 1);
    kept.search().unwrap().finish(0);
    let searches: Vec<_> = (0..IDLE_SEARCHES)
        .map(|_| dropped.search().unwrap())
        .collect();
    caches.evict(1, 1);
    for search in searches {
        search.finish(REFUSED_CODES);
    }
    assert!(kept.contains(ID));
}

/// A pending copy holding one code, caught up to `position`.
fn pending_copy(position: u64) -> Arc<Copy> {
    let mut segment = Segment::default();
    segment.push(position, ID, &[1, 2]);
    let tag = Tag {
        version: version(1),
        position,
    };
    Arc::new(Copy::loaded(tag, segment))
}

#[test]
fn a_pending_copy_published_while_its_index_is_dropped_gives_its_room_back() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let dropped = caches.get(1, 1);

    // The drop lands after the publisher's check, while it holds the update.
    dropped.pending.publish_if(pending_copy(0), || {
        caches.evict(1, 1);
        true
    });
    assert!(dropped.pending.load().tag().is_none());
    assert_eq!(budget.used(), 0);

    dropped.publish_pending(pending_copy(1));
    dropped.pending.publish(pending_copy(1));
    assert!(dropped.pending.load().tag().is_none());
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_drop_during_an_update_clears_the_pending_copy_when_the_update_ends() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let dropped = caches.get(1, 1);
    dropped.publish_pending(pending_copy(0));
    assert!(budget.used() > 0);

    let update = dropped.pending.begin_update().unwrap();
    caches.evict(1, 1);
    assert!(dropped.pending.load().tag().is_some());
    drop(update);
    assert!(dropped.pending.load().tag().is_none());
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_search_reads_and_fills_only_its_own_generation() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let cold = caches.get(1, 1);
    let mut codes = Codes::default();
    codes.insert(ID, &[3, 4], Some(7)).unwrap();
    cold.replace(version(2), codes);

    assert_eq!(cold.get_at(ID, Some(version(1))), None);
    assert_eq!(
        cold.get_at(ID, Some(version(2))),
        Some((vec![3, 4], Some(7)))
    );
    let seen = cold.idle(0).unwrap();
    assert!(cold.take(seen, 0));
    assert!(cold.insert_at(ID, (vec![1, 2], Some(5)), Some(version(1))));
    assert_eq!(cold.get_at(ID, Some(version(2))), None);
    assert!(cold.insert_at(ID, (vec![3, 4], Some(7)), Some(version(2))));
    assert_eq!(
        cold.get_at(ID, Some(version(2))),
        Some((vec![3, 4], Some(7)))
    );
}

#[test]
fn a_refused_code_is_reported_and_other_skips_are_not() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cache = caches.get(1, 1);
    load(&cache, 1);
    let rest = budget.charge(budget.limit() - budget.used()).unwrap();
    assert!(!cache.insert_at(NodeId(2), (vec![1, 2], None), Some(version(1))));
    assert!(cache.insert_at(NodeId(2), (vec![1, 2], None), Some(version(2))));
    let _reload = cache.begin_reload(version(2)).unwrap();
    assert!(cache.insert_at(NodeId(2), (vec![1, 2], None), Some(version(1))));
    drop(rest);
}

/// Nine indexes searched in rotation, every search under pressure: each is
/// searched as often as the others, so none is idle to any.
#[test]
fn regularly_searched_indexes_keep_their_codes_under_pressure() {
    let caches = CodeCaches::new(MemoryBudget::new(4_096));
    let indexes: Vec<Arc<CodeCache>> = (0..9).map(|index| caches.get(index, 1)).collect();
    for cache in &indexes {
        cache.insert_at(ID, (vec![1, 2], None), None);
    }
    for _ in 0..2 * IDLE_SEARCHES {
        for cache in &indexes {
            search_under_pressure(cache);
        }
    }
    let lost: Vec<_> = (0..indexes.len())
        .filter(|index| !indexes[*index].contains(ID))
        .collect();
    assert!(lost.is_empty(), "indexes that lost their codes: {lost:?}");
}

/// Newer searches of the requester have written their ticks and none has
/// published: its latest tick is older than its last searches, as an idle
/// index's is.
#[test]
fn an_index_under_pressure_never_takes_its_own_codes() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let only = caches.get(1, 1);
    only.insert_at(ID, (vec![1, 2], None), None);
    let search = only.search().unwrap();
    for tick in 2..2 + IDLE_SEARCHES as u64 {
        only.activity.enter(tick);
    }
    assert!(only.idle(1).is_some());
    assert!(!caches.registry.reclaim(&only));
    assert!(only.contains(ID));
    search.finish(0);
}

/// The registry iterates in hash order, which differs from run to run.
#[test]
fn the_least_recently_searched_idle_index_goes_first() {
    for _ in 0..64 {
        let caches = CodeCaches::new(MemoryBudget::new(4_096));
        let oldest = caches.get(1, 1);
        let newer = caches.get(2, 1);
        let hot = caches.get(3, 1);
        load(&oldest, 1);
        load(&newer, 1);
        oldest.search().unwrap().finish(0);
        newer.search().unwrap().finish(0);
        for _ in 0..IDLE_SEARCHES {
            search_under_pressure(&hot);
        }
        assert!(!oldest.contains(ID));
        assert!(newer.contains(ID));
    }
}

#[test]
fn a_search_that_begins_between_the_idle_check_and_the_swap_keeps_its_codes() {
    let budget = MemoryBudget::new(1_024);
    let caches = CodeCaches::new(budget.clone());
    let cold = caches.get(1, 1);
    load(&cold, 1);
    let held = budget.used();
    cold.search().unwrap().finish(0);

    let seen = cold.idle(1).unwrap();
    let search = cold.search().unwrap();
    assert!(!cold.take(seen, 1));
    assert!(cold.contains(ID));
    assert_eq!(cold.get_at(ID, Some(version(1))), Some((vec![1, 2], None)));
    search.finish(0);
    kovan::flush();
    assert_eq!(budget.used(), held);

    let seen = cold.idle(2).unwrap();
    assert!(cold.take(seen, 2));
    assert!(!cold.contains(ID));
}

#[test]
fn pressure_is_counted_between_looks() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    load(&cold, 1);
    cold.search().unwrap().finish(0);
    for _ in 0..IDLE_SEARCHES {
        hot.search().unwrap().finish(0);
    }
    assert!(cold.contains(ID));
    hot.search().unwrap().finish(REFUSED_CODES - 1);
    for _ in 0..IDLE_SEARCHES - 2 {
        hot.search().unwrap().finish(0);
    }
    assert!(cold.contains(ID));
    hot.search().unwrap().finish(1);
    assert!(!cold.contains(ID));
}

#[test]
fn refused_codes_are_reset_even_when_a_look_finds_no_idle_index() {
    let caches = CodeCaches::new(MemoryBudget::new(1_024));
    let cold = caches.get(1, 1);
    let hot = caches.get(2, 1);
    load(&cold, 1);

    for _ in 0..IDLE_SEARCHES - 1 {
        hot.search().unwrap().finish(REFUSED_CODES);
    }
    cold.search().unwrap().finish(0);
    hot.search().unwrap().finish(REFUSED_CODES);
    assert!(cold.contains(ID));

    for _ in 0..IDLE_SEARCHES {
        hot.search().unwrap().finish(0);
    }
    assert!(cold.contains(ID));
}
