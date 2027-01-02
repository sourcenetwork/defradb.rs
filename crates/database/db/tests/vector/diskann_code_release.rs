//! Once a merge has committed, the node gives back the codes it made old, and
//! nothing else (`proofs/tla/VectorMemoryBudget.tla` `Release`).

use db::index::vector::budget::MemoryBudget;
use db::index::vector::engine::diskann::{CodeCache, Codes, Version};
use db::index::vector::store::NodeId;

/// Room for every code here.
const ROOM: u64 = 1 << 20;

/// `generation` of the one training most of these caches stand for.
fn version(generation: u64) -> Version {
    Version {
        epoch: 0,
        training: None,
        generation,
    }
}

/// Codes for nodes 1 to 100.
fn codes() -> Codes {
    let mut codes = Codes::default();
    for id in 1..=100u64 {
        codes.insert(NodeId(id), &id.to_le_bytes(), None).unwrap();
    }
    codes
}

/// A cache holding [`codes`] and one miss, both of `held`.
fn loaded(held: Version) -> CodeCache {
    let cache = CodeCache::with_budget(MemoryBudget::new(ROOM));
    cache.replace(held, codes());
    cache.insert_at(NodeId(500), (vec![5; 8], None), Some(held));
    assert!(cache.get(NodeId(500)).is_some());
    cache
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_release_gives_back_the_codes_and_misses_of_older_versions() {
    let later_epoch = Version {
        epoch: 1,
        ..version(0)
    };
    for (held, merged) in [(version(1), version(2)), (version(5), later_epoch)] {
        let cache = loaded(held);

        cache.release_superseded(merged);

        assert_eq!(cache.budget().used(), 0, "{held:?} after {merged:?}");
        assert_eq!(cache.resident_bytes(), 0);
        assert_eq!(cache.get(NodeId(1)), None);
        assert_eq!(cache.get(NodeId(500)), None);
    }
}

/// A search can load the merge's own version, or a later one, before the
/// release runs. Those codes are current, and so may be another training's.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_release_keeps_the_codes_the_merge_did_not_make_old() {
    let merged = version(2);
    let other_training = Version {
        training: Some(7),
        ..version(1)
    };
    let later_epoch = Version {
        epoch: 1,
        ..version(0)
    };
    for held in [merged, version(3), other_training, later_epoch] {
        let cache = loaded(held);
        let used = cache.budget().used();

        cache.release_superseded(merged);

        assert_eq!(cache.budget().used(), used, "{held:?}");
        assert!(cache.get_at(NodeId(1), Some(held)).is_some(), "{held:?}");
        assert!(cache.get_at(NodeId(500), Some(held)).is_some(), "{held:?}");
    }
}

/// A reload under way keeps its claim and its room, whether it began before
/// the merge committed, for an older snapshot, or after it.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_release_leaves_a_running_reload_alone() {
    let merged = version(3);
    for wanted in [version(2), merged] {
        let cache = loaded(version(1));
        let mut reload = cache.begin_reload(wanted).unwrap();
        let _ = reload.insert(NodeId(1), &[9; 8], None).unwrap();
        let taken = cache.budget().used();
        assert!(taken > 0);

        cache.release_superseded(merged);

        assert_eq!(cache.budget().used(), taken, "{wanted:?}");
        reload.finish();
        assert_eq!(
            cache.get_at(NodeId(1), Some(wanted)),
            Some((vec![9; 8], None)),
            "the reload of {wanted:?} published"
        );
        assert_eq!(cache.budget().used(), cache.resident_bytes());
    }
}

/// The cache still names the version it released. A reader of an older
/// snapshot does not load those codes again, and a reader of the merged graph
/// loads its own.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_released_version_is_not_loaded_again_and_the_next_one_is() {
    let cache = loaded(version(1));

    cache.release_superseded(version(2));

    assert!(cache.is_current(version(1)));
    assert!(cache.begin_reload(version(1)).is_none(), "an old reader");
    assert!(!cache.is_current(version(2)));
    assert!(cache.begin_reload(version(2)).is_some(), "a new reader");
}

/// What the released cache still does for a reader of the old version: it
/// keeps a code that reader reads, as after a reclamation. A reader of the
/// merged graph gets nothing from it and puts nothing in it.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_shared_codes")]
fn a_released_cache_keeps_an_old_readers_misses_only() {
    let cache = loaded(version(1));
    cache.release_superseded(version(2));

    cache.insert_at(NodeId(1), (vec![1; 8], None), Some(version(1)));
    cache.insert_at(NodeId(2), (vec![2; 8], None), Some(version(2)));

    assert!(cache.get_at(NodeId(1), Some(version(1))).is_some());
    assert_eq!(cache.get_at(NodeId(1), Some(version(2))), None);
    assert_eq!(cache.get(NodeId(2)), None);
}
