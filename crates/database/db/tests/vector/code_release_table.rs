use std::sync::Arc;

use super::{CodeCache, Codes, Version};
use crate::index::vector::store::NodeId;

const fn version(generation: u64) -> Version {
    Version {
        epoch: 0,
        training: None,
        generation,
    }
}

/// A reclamation empties a table, and puts the old one back if the index was
/// searched meanwhile, but only over the empty table it put in. A release
/// after a merge therefore replaces the table even when there is nothing left
/// to give back.
#[test]
fn a_release_replaces_a_table_that_holds_nothing() {
    let cache = CodeCache::default();
    cache.replace(version(1), Codes::default());
    let emptied = Arc::clone(&cache.loaded.load());

    cache.release_superseded(version(2));

    assert!(!Arc::ptr_eq(&emptied, &cache.loaded.load()));
}

/// The room goes back with the release, not when the last reader of the old
/// table has finished with it.
#[test]
fn a_release_gives_the_room_back_while_a_reader_still_holds_the_table() {
    let cache = CodeCache::default();
    let mut codes = Codes::default();
    codes.insert(NodeId(1), &[7; 8], None).unwrap();
    cache.replace(version(1), codes);
    let reading = Arc::clone(&cache.loaded.load());
    assert!(cache.budget().used() > 0);

    cache.release_superseded(version(2));

    assert_eq!(cache.budget().used(), 0);
    drop(reading);
}
