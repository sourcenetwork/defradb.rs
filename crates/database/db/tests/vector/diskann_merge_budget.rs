//! A DiskANN merge stages at most its byte budget before it commits, so no
//! merge outgrows what the storage engine will log in one write, however
//! large the graph or the backlog. What it leaves, the next plan carries on
//! with, and every round leaves the graph and the pending log agreeing.

use crate::diskann_engine::{all, built, corpus, count, pending, recall, CORPUS, K};
use crate::diskann_engine::{params, SEED};
use crate::diskann_streaming::{fresh, merge_due_outcome, trained_store, value};
use db::index::vector::engine::ann::VectorIndexEngine;
use db::index::vector::engine::diskann::codec;
use db::index::vector::engine::diskann::MergeOutcome;
use db::index::vector::engine::diskann::{DiskAnn, DiskAnnParams};
use db::index::vector::store::{MemoryNodeStore, NodeId};
use defra_core::vector::Metric;
use storage::corekv::Store;
use storage::index::CollectionIndex;

/// Small enough that the backlogs below take a dozen merges, and above what
/// one insert stages here (a record of 24 neighbours is about 600 bytes), so
/// every round links several.
const BUDGET: u64 = 96 * 1024;

type Index = db::index::vector::engine::diskann::DiskAnn<MemoryNodeStore>;

/// Runs merges to exhaustion, each on a fresh plan the way the sweep does,
/// checking after every one what the graph and the log hold.
async fn drain(
    index: &mut Index,
    extra: &[(NodeId, Vec<f32>)],
    base: usize,
    budget: u64,
) -> Vec<MergeOutcome> {
    let mut rounds = Vec::new();
    let mut consumed = 0;
    loop {
        let plan = index.merge_plan().await.unwrap();
        if plan.is_empty() {
            return rounds;
        }
        let outcome = index.merge(plan).await.unwrap();
        // The graph state a merge ends with is the only write past the line.
        assert!(
            outcome.staged_bytes <= budget + 1024 || outcome.consumed == 1,
            "a round staged {} bytes against a budget of {budget}",
            outcome.staged_bytes
        );
        consumed += outcome.consumed;
        // Only what a round linked left the log, and only that is in the
        // graph: no vector is both dropped from the log and missing from the
        // graph.
        assert_eq!(pending(index).await, extra.len() - consumed);
        assert_eq!(count(index, codec::GRAPH).await, base + consumed);
        let (done, waiting) = extra.split_at(consumed);
        for (id, vector) in done.iter().chain(waiting).step_by(7) {
            let hits = index.search(vector.as_slice(), 1, None).await.unwrap();
            assert_eq!(hits[0].id, *id, "{id:?} is searchable after round");
        }
        rounds.push(outcome);
        assert!(rounds.len() < 1_000, "the merge is not making progress");
    }
}

async fn with_pending(budget: u64, extra: usize) -> (Index, Vec<(NodeId, Vec<f32>)>, usize) {
    let (vectors, _) = corpus();
    let base = CORPUS - extra;
    let mut index = built(&vectors[..base]).await.with_merge_budget(budget);
    let mut added = Vec::new();
    for (i, vector) in vectors[base..].iter().enumerate() {
        let id = NodeId((base + i) as u64 + 1);
        index.insert(id, vector).await.unwrap();
        added.push((id, vector.clone()));
    }
    (index, added, base)
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_merge_stops_at_its_budget_and_the_next_plan_carries_on() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let (mut index, extra, base) = with_pending(BUDGET, 200).await;
        let rounds = drain(&mut index, &extra, base, BUDGET).await;

        assert!(
            rounds.len() >= 4,
            "a budget of {BUDGET} bytes took {} merges",
            rounds.len()
        );
        assert!(rounds[..rounds.len() - 1].iter().all(|r| !r.complete));
        assert!(rounds.last().unwrap().complete);
        assert_eq!(pending(&index).await, 0);
        assert_eq!(count(&index, codec::GRAPH).await, CORPUS);
        assert_eq!(index.state().await.unwrap().unwrap().live, CORPUS as u64);
        let recall = recall(&index, &vectors, &all(CORPUS), &queries).await;
        assert!(
            recall >= 0.9,
            "recall@{K} after budgeted merges is {recall}"
        );
    })
    .unwrap()
}

/// With the default budget the same backlog is one merge: the budget costs a
/// graph that fits nothing.
#[test]
fn a_backlog_under_the_budget_merges_in_one_round() {
    workers::block_on(async {
        let budget = db_default_budget();
        let (mut index, extra, base) = with_pending(budget, 200).await;
        let rounds = drain(&mut index, &extra, base, budget).await;
        assert_eq!(rounds.len(), 1);
        assert!(rounds[0].complete);
        assert_eq!(rounds[0].consumed, 200);
    })
    .unwrap()
}

fn db_default_budget() -> u64 {
    db::index::vector::engine::diskann::MERGE_TXN_BYTES
}

/// A budget no insert fits still links one insert a round, or a backlog
/// behind a record larger than the budget would never drain.
#[test]
fn a_budget_below_one_insert_still_links_one_insert_a_round() {
    workers::block_on(async {
        let (mut index, extra, base) = with_pending(1, 12).await;
        let rounds = drain(&mut index, &extra, base, 1).await;
        assert_eq!(rounds.len(), 12);
        assert!(rounds.iter().all(|round| round.consumed == 1));
    })
    .unwrap()
}

/// A vector updated while pending has an entry per version. A merge that
/// stops between two of them leaves the later one for the next merge, which
/// links the vector as it then is.
#[test]
fn an_update_split_across_merges_is_linked_as_it_now_is() {
    workers::block_on(async {
        let (mut index, extra, base) = with_pending(BUDGET, 60).await;
        let mut updated = Vec::new();
        for (i, (id, _)) in extra.iter().take(20).enumerate() {
            let vector = fresh(0xF00D + i as u64);
            index.insert(*id, &vector).await.unwrap();
            updated.push((*id, vector));
        }
        let mut rounds = 0;
        loop {
            let plan = index.merge_plan().await.unwrap();
            if plan.is_empty() {
                break;
            }
            let outcome = index.merge(plan).await.unwrap();
            assert!(outcome.consumed > 0);
            rounds += 1;
        }
        assert!(rounds >= 2, "the backlog fit one merge");
        assert_eq!(pending(&index).await, 0);
        assert_eq!(count(&index, codec::GRAPH).await, base + extra.len());
        for (id, vector) in &updated {
            let hits = index.search(vector.as_slice(), 1, None).await.unwrap();
            assert_eq!(hits[0].id, *id, "{id:?} is found by its newest vector");
        }
    })
    .unwrap()
}

/// The resident layout keeps its codes apart from small records, and its
/// merge stages both: the budget holds for the pair.
#[test]
fn a_resident_graph_merges_in_budgeted_rounds() {
    workers::block_on(async {
        let (vectors, _) = corpus();
        let base = CORPUS - 200;
        let params = DiskAnnParams {
            resident_codes: true,
            ..params()
        };
        let mut index =
            DiskAnn::try_new(MemoryNodeStore::new(), Metric::Cosine, params, SEED).unwrap();
        for (i, vector) in vectors[..base].iter().enumerate() {
            index.insert(NodeId(i as u64 + 1), vector).await.unwrap();
        }
        index.build().await.unwrap();
        let mut index = index.with_merge_budget(BUDGET);
        let mut extra = Vec::new();
        for (i, vector) in vectors[base..].iter().enumerate() {
            let id = NodeId((base + i) as u64 + 1);
            index.insert(id, vector).await.unwrap();
            extra.push((id, vector.clone()));
        }
        let rounds = drain(&mut index, &extra, base, BUDGET).await;
        assert!(
            rounds.len() >= 2,
            "a budget of {BUDGET} bytes took one merge"
        );
        assert!(rounds.last().unwrap().complete);
    })
    .unwrap()
}

/// Tombstones are consolidated in rounds too: a round that runs out of room
/// patches what it can and leaves the tombstones in place, with the edges
/// into them, until a later round has patched every node that has one.
#[test]
fn consolidation_runs_in_budgeted_rounds() {
    workers::block_on(async {
        let (vectors, queries) = corpus();
        let mut index = built(&vectors).await.with_merge_budget(24 * 1024);
        for id in 1..=130 {
            index.delete(NodeId(id)).await.unwrap();
        }
        let (mut rounds, mut partial) = (0, 0);
        loop {
            let plan = index.merge_plan().await.unwrap();
            if plan.is_empty() {
                break;
            }
            let outcome = index.merge(plan).await.unwrap();
            rounds += 1;
            assert!(rounds < 1_000, "consolidation is not making progress");
            if outcome.complete {
                continue;
            }
            partial += 1;
            // Not done: every tombstone is still marked and still has its
            // record, so a walk through an edge into one still finds it.
            assert_eq!(count(&index, codec::DELETED).await, 130);
            assert_eq!(count(&index, codec::GRAPH).await, CORPUS);
            for hit in index.search(vectors[0].as_slice(), K, None).await.unwrap() {
                assert!(hit.id.0 > 130, "returned deleted {:?}", hit.id);
            }
        }
        assert!(partial >= 2, "consolidation took {partial} partial rounds");
        assert_eq!(count(&index, codec::DELETED).await, 0);
        assert_eq!(count(&index, codec::GRAPH).await, CORPUS - 130);
        let live: rapidhash::RapidHashSet<u64> = (131..=CORPUS as u64).collect();
        let recall = recall(&index, &vectors, &live, &queries).await;
        assert!(
            recall >= 0.9,
            "recall@{K} after budgeted rounds is {recall}"
        );
    })
    .unwrap()
}

/// A merge always links at least one vector, so one insert's worst case has
/// to fit the storage engine's limit with room to spare; settings that
/// cannot are refused when the index is created, with the settings to
/// change, and the same for an `m` that does not divide the dimensions.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn settings_whose_one_insert_outgrows_a_merge_are_refused_at_creation() {
    let defaults = schema::DiskAnnParams::default();
    assert!(defaults.creation_errors("idx", 768).is_empty());
    assert!(defaults.creation_errors("idx", 1_536).is_empty());

    // R 1024 over 1,536 dimensions stages 273 MB for one insert: a merge
    // links it alone, and that fits.
    let wide = schema::DiskAnnParams {
        r: 1_024,
        ..schema::DiskAnnParams::default()
    };
    assert!(wide.creation_errors("idx", 1_536).is_empty());

    let heavy = schema::DiskAnnParams { m: 768, ..wide };
    let errors = heavy.creation_errors("idx", 1_536);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("lower R or m"), "{errors:?}");

    let uneven = schema::DiskAnnParams {
        m: 7,
        ..schema::DiskAnnParams::default()
    };
    let errors = uneven.creation_errors("idx", 16);
    assert!(errors[0].contains("must divide"), "{errors:?}");
}

/// The engine does not refuse an index the schema would now refuse: one
/// stored before the check still opens and takes writes.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn an_index_over_the_creation_bound_still_takes_writes() {
    let heavy = DiskAnnParams {
        r: 1_024,
        m: 768,
        ..DiskAnnParams::default()
    };
    heavy.validate_dimensions(1_536).unwrap();
    let diskann = DiskAnn::try_new(MemoryNodeStore::new(), Metric::Cosine, heavy, SEED).unwrap();
    workers::block_on(async {
        let mut diskann = diskann;
        diskann.insert(NodeId(1), &vec![0.5; 1_536]).await.unwrap();
    })
    .unwrap();
}

/// A merge that did not commit is counted under its reason: a conflict with a
/// concurrent update, which the next sweep retries, apart from a failure,
/// which it plans again unchanged.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_failure_visible")]
fn a_conflicting_merge_is_counted_as_a_conflict_and_any_other_as_failed() {
    use db::index::vector::rebuild_task::report_merge_failure;

    let before = telemetry::vector_merge_error_count();
    let conflict = db::Error::from(query::txn::OwnerChanged);
    assert_eq!(
        report_merge_failure("Item", "idx", &conflict, false),
        "conflict"
    );
    assert_eq!(telemetry::vector_merge_error_count() - before, 1);
    let failure = db::Error::Other("the write is too large".into());
    assert_eq!(
        report_merge_failure("Item", "idx", &failure, false),
        "failed"
    );
    assert_eq!(telemetry::vector_merge_error_count() - before, 2);
    // The same error from a merge a drop or a reindex overtook is a conflict.
    assert_eq!(
        report_merge_failure("Item", "idx", &failure, true),
        "conflict"
    );
    assert_eq!(telemetry::vector_merge_error_count() - before, 3);
}

/// A plan reads at most what the merge budget lets its merge truncate, so a
/// small budget with a long backlog of re-embeddings plans a few entries a
/// round rather than all of them. Planned under the default budget, the same
/// backlog names thousands of log entries and the merge reserves their deletes
/// before it links anything, so every round it stops at its budget has linked
/// one vector. The last round takes what is left, however little.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_plan_made_through_a_vector_index_respects_its_merge_budget() {
    workers::block_on(async {
        let (store, index) = trained_store().await;
        let index = index.with_merge_budget(BUDGET);
        let (vectors, _) = corpus();
        // Re-embeds: one log entry each, over the same few vectors.
        let mut write = store.new_txn(false).await.unwrap();
        for i in 0..3_000usize {
            let id = (i % 1_024) as u64 + 1;
            index
                .save(&mut write, id, &value(&vectors[(i + 1) % vectors.len()]))
                .await
                .unwrap();
        }
        write.commit().await.unwrap();

        let mut rounds = 0;
        while let Some(outcome) = merge_due_outcome(&store, &index).await {
            assert!(
                outcome.staged_bytes <= BUDGET + 1024,
                "a round staged {} bytes against a budget of {BUDGET}",
                outcome.staged_bytes
            );
            assert!(
                outcome.complete || outcome.consumed > 1,
                "a round that stopped at its budget linked {} vectors: its plan outgrew it",
                outcome.consumed
            );
            rounds += 1;
            assert!(rounds < 1_000, "the merge is not making progress");
        }
        assert!(rounds > 1, "the backlog fit one round: it tests nothing");
    })
    .unwrap();
}
