use std::sync::Arc;

use defra_core::vector::Metric;

use super::{MergeCodes, PendingUpdate, Version, Written};
use crate::index::vector::budget::MemoryBudget;
use crate::index::vector::engine::ann::VectorIndexEngine;
use crate::index::vector::engine::diskann::{
    CodeCache, DiskAnn, DiskAnnParams, MAX_PLAN_DELETED, MAX_PLAN_PENDING,
};
use crate::index::vector::store::{MemoryNodeStore, NodeId};

const ID: NodeId = NodeId(1);
const VERSION: Version = Version {
    epoch: 0,
    training: None,
    generation: 1,
};

/// What `note` is given where no room may be asked for.
fn unasked<'codes>() -> Option<PendingUpdate<'codes>> {
    panic!("no room is to be taken")
}

/// The rules a merge through the engine never reaches, since it writes a node
/// at most once.
#[test]
fn a_node_written_again_is_charged_once_and_a_delete_gives_its_room_back() {
    let budget = MemoryBudget::new(1_024);
    let cache = CodeCache::default();
    let mut merge = MergeCodes::at(VERSION, &budget);

    merge.note(ID, Some((&[1, 2, 3, 4], None)), || cache.hold_room());
    let one = budget.used();
    assert!(one > 4, "{one} bytes for a code of four");
    merge.note(ID, Some((&[5, 6, 7, 8], Some(3))), || cache.hold_room());
    assert_eq!(budget.used(), one, "written again");
    // Its room is taken already, so a running reload changes nothing.
    merge.note(ID, Some((&[9, 9, 9, 9], Some(3))), || None);
    assert_eq!(budget.used(), one, "written again while a reload runs");

    merge.note(ID, None, || cache.hold_room());
    assert_eq!(budget.used(), 0, "deleted");

    merge.note(NodeId(2), Some((&[1, 2, 3, 4], None)), || None);
    assert_eq!(budget.used(), 0, "not kept");
    assert!(
        merge.written.contains_key(&NodeId(2)),
        "a code the merge did not keep is still one it wrote"
    );

    merge.note(NodeId(3), Some((&[1, 2, 3, 4], None)), || cache.hold_room());
    assert_eq!(budget.used(), one);
    drop(merge);
    assert_eq!(budget.used(), 0, "the merge ended");
}

/// A reload frees the old codes to have their room. The merge checks that no
/// reload runs and takes its room as one step, so none begins in between.
#[test]
fn a_merge_takes_no_room_while_a_reload_is_beginning() {
    let budget = MemoryBudget::new(1_024);
    let cache = Arc::new(CodeCache::with_budget(budget.clone()));
    let mut index = DiskAnn::try_new(
        MemoryNodeStore::new(),
        Metric::Cosine,
        DiskAnnParams {
            resident_codes: true,
            ..DiskAnnParams::default()
        },
        7,
    )
    .unwrap()
    .with_codes(cache.clone());
    index.merging = MergeCodes::at(VERSION, &budget);
    // What a reload holds from before it publishes its claim until it has
    // released the old codes.
    let _beginning = cache.pending.begin_update().unwrap();

    index.note_code_written(ID, Some((&[1, 2, 3, 4], None)));

    assert_eq!(budget.used(), 0, "the room was the reload's to take");
    assert!(index.merging.written.contains_key(&ID));
}

/// Holding off a reload is for taking room. A delete, a write outside a merge
/// and a node written again in the room it holds take none, so they never ask.
#[test]
fn a_merge_holds_off_a_reload_only_to_take_room() {
    let budget = MemoryBudget::new(1_024);
    let cache = CodeCache::default();

    let mut outside = MergeCodes::default();
    outside.note(ID, Some((&[1, 2, 3, 4], None)), unasked);
    outside.note(ID, None, unasked);

    let mut merge = MergeCodes::at(VERSION, &budget);
    merge.note(NodeId(2), None, unasked);
    merge.note(ID, Some((&[1, 2, 3, 4], None)), || cache.hold_room());
    assert!(budget.used() > 0, "the first write takes room");
    merge.note(ID, Some((&[5, 6, 7, 8], None)), unasked);
    merge.note(ID, None, unasked);
}

/// The notes are not charged to the budget. This is what the largest plan's
/// can reach: one per insert and one per delete, none holding its code.
#[test]
fn the_notes_of_the_largest_plan_stay_under_six_mib() {
    let budget = MemoryBudget::new(0);
    let cache = CodeCache::default();
    let mut merge = MergeCodes::at(VERSION, &budget);
    for id in 0..(MAX_PLAN_PENDING + MAX_PLAN_DELETED) as u64 {
        merge.note(NodeId(id), Some((&[0; 8], None)), || cache.hold_room());
    }
    assert_eq!(merge.written.len(), MAX_PLAN_PENDING + MAX_PLAN_DELETED);
    // hashbrown fills 7/8 of its slots, each an entry and a control byte.
    let slots = (merge.written.capacity() * 8 / 7).next_power_of_two();
    let bytes = slots * (size_of::<(NodeId, Written)>() + 1);
    assert_eq!(budget.used(), 0);
    assert!(bytes <= 6 << 20, "{bytes} bytes of notes");
}

/// An index without resident codes reads none, so its merge keeps no notes,
/// whatever it consolidates.
#[test]
fn a_merge_of_an_index_without_resident_codes_keeps_no_notes() {
    workers::block_on(async {
        let cache = Arc::new(CodeCache::default());
        let mut index = DiskAnn::try_new(
            MemoryNodeStore::new(),
            Metric::Cosine,
            DiskAnnParams {
                r: 8,
                m: 2,
                ..DiskAnnParams::default()
            },
            7,
        )
        .unwrap()
        .with_codes(cache);
        let vector = |id: u64| [1.0, (id % 17) as f32, (id % 29) as f32, (id % 53) as f32];
        for id in 1..=1_100 {
            index.insert(NodeId(id), &vector(id)).await.unwrap();
        }
        index.build().await.unwrap();
        for id in 1..=200 {
            index.delete(NodeId(id)).await.unwrap();
        }
        let plan = index.merge_plan().await.unwrap();
        assert!(!plan.is_empty(), "the merge consolidates");

        index.apply(plan).await.unwrap();

        assert!(index.merging.written.is_empty());
    })
    .unwrap()
}
