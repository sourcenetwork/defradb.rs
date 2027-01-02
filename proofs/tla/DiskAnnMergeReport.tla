---- MODULE DiskAnnMergeReport ----
\* The story, in plain words.
\*
\* A DiskANN index's background merge reads its index's first codebook. When
\* the codebook is gone the merge fails, and the node has to say why. There are
\* two very different reasons:
\*   * somebody is clearing the index: a drop or a reindex overtook the merge.
\*     Nothing is wrong, so the failure is counted as a `conflict`;
\*   * nobody is clearing it: the index is damaged, or a reindex cleared it
\*     and then stopped. It is counted as `failed`, logged as an error, and
\*     somebody has to look.
\*
\* How the node tells them apart:
\*   * a drop takes the index out of the collection's definition before it
\*     removes a key, and the index never comes back;
\*   * a reindex records that it is owed, and which indexes it rebuilds,
\*     before or with the commit that removes the first key, and the commit
\*     that builds the indexes again removes the record;
\*   * a reindex that stops at a unique index marks its record, and a try
\*     again removes the mark before, or with, the first key it removes.
\*
\* Who acts:
\*   * one merge: it begins, taking a snapshot, later fails on a missing
\*     codebook, and is reported then;
\*   * a drop: it leaves the definition, then removes the codebook;
\*   * a reindex of this index: its first page records it is owed and removes
\*     the codebook; then it either builds the index again and removes the
\*     record, or stops at a unique index, leaving the codebook removed and
\*     the record marked. A try again unmarks the record and clears again;
\*   * a reindex of another index of the collection: it records it is owed,
\*     touches nothing of this index, and later removes the record;
\*   * damage: the codebook is lost with nobody clearing anything.
\*
\* A truncate does not take this path: it moves the index to a new epoch and
\* clears the old one afterwards, so a merge under way conflicts at its commit,
\* on the live epoch it read (index.rs `VectorIndex::merge`), and is counted
\* as a `conflict` like any other.
\*
\* What must never happen:
\*   * a merge a clear overtook is reported as a failure
\*     (INV_ClearIsAConflict);
\*   * a merge that found a healthy index damaged is reported as a conflict
\*     (INV_DamageIsAFailure);
\*   * a merge that found the index left cleared by a stopped reindex is
\*     reported as a conflict (INV_StoppedIsAFailure).
\*
\* Known limit, left out of the model: a reindex that keeps failing for a
\* reason other than a unique index leaves no mark (reindex/failure.rs
\* `record_failure` returns early), so its record stays owed as "this" and
\* every failed merge of the index is counted as `conflict`, real damage
\* included. `Damage` is therefore not enabled while owed is "this", and
\* INV_DamageIsAFailure leaves that case out.
\*
\* The guards the Rust code keeps:
\*   * OwedRead = "snapshot": the owed record is read in the merge's own
\*     transaction, not after the failure (rebuild_task.rs `FailedMerge::on`);
\*   * LooksForIndex: the definition is looked at for the index
\*     (rebuild_task.rs `DB::merge_diskann`, `DB::holds_index`);
\*   * AsksWhichIndex: an owed record counts only if it rebuilds this index
\*     (owed.rs `reindex_rebuilds`);
\*   * SkipsStopped: a marked record does not count (owed.rs
\*     `reindex_rebuilds`);
\*   * MissingIsNotEnough: a missing codebook alone does not make a conflict.
\*
\* Rust anchors: `crates/database/db/src/index/vector/rebuild_task.rs`
\* `merge_diskann`, `merge_diskann_once`, `FailedMerge::on`, `holds_index`,
\* `report_merge_failure`;
\* `crates/database/db/src/definition/migration/reindex/owed.rs`
\* `reindex_rebuilds`, `record_failure`, `retry_failed`;
\* `.../reindex/page.rs` `ReindexPage::step`.

\* OwedRead: where the owed record is read: "snapshot" (the merge's own
\*   transaction), "later" (after the merge failed) or "never".
\* LooksForIndex, MissingIsNotEnough, AsksWhichIndex, SkipsStopped: the other
\*   guards, switches so a RED configuration can turn one off.
CONSTANTS OwedRead, LooksForIndex, MissingIsNotEnough, AsksWhichIndex,
          SkipsStopped

\* codebook: whether the index's first codebook is there.
\* listed: whether the collection's definition still has the index.
\* owed: the reindex recorded as owed to the collection: "none", one that
\*   rebuilds "this" index, such a one "stopped" at a unique index, or one of
\*   an "other" index alone.
\* damaged: whether the codebook is missing because it was lost, not cleared.
\* merge: the merge's phase ("idle", "open", "reported"), what its snapshot
\*   saw (the codebook, the owed record, and whether the loss was damage), and
\*   whether the definition had the index, as of the report once reported.
\* reason: what the merge was reported as ("none", "conflict", "failed").
VARIABLES codebook, listed, owed, damaged, merge, reason

\* Every variable, for stuttering steps.
vars == <<codebook, listed, owed, damaged, merge, reason>>

\* A healthy, built index, and no merge yet.
Init ==
    /\ codebook = TRUE
    /\ listed = TRUE
    /\ owed = "none"
    /\ damaged = FALSE
    /\ merge = [phase |-> "idle", codebook |-> TRUE, owed |-> "none",
                damage |-> FALSE, listed |-> TRUE]
    /\ reason = "none"

\* A drop commits the definition without the index.
DropDefinition ==
    /\ listed
    /\ listed' = FALSE
    /\ UNCHANGED <<codebook, owed, damaged, merge, reason>>

\* A page of that drop removes the codebook. It runs only once the definition
\* no longer has the index.
DropClears ==
    /\ ~listed
    /\ codebook
    /\ codebook' = FALSE
    /\ UNCHANGED <<listed, owed, damaged, merge, reason>>

\* The first page of a reindex of this index: one commit records it as owed
\* and removes the codebook. From a "stopped" record this is the try again:
\* the same commit takes the mark off and clears.
ReindexClears ==
    /\ listed
    /\ owed # "this"
    /\ owed' = "this"
    /\ codebook' = FALSE
    /\ damaged' = FALSE
    /\ UNCHANGED <<listed, merge, reason>>

\* The reindex's last page: one commit builds the index again and removes the
\* record.
ReindexFinishes ==
    /\ owed = "this"
    /\ owed' = "none"
    /\ codebook' = TRUE
    /\ UNCHANGED <<listed, damaged, merge, reason>>

\* The reindex of this index stops at a unique index: the pages that cleared
\* stay committed, so the codebook stays removed, and one commit marks the
\* record.
ReindexStops ==
    /\ owed = "this"
    /\ owed' = "stopped"
    /\ UNCHANGED <<codebook, listed, damaged, merge, reason>>

\* A reindex of another index alone is recorded as owed, or finishes and
\* removes its record. Neither touches this index.
ReindexOfAnother ==
    /\ owed \in {"none", "other"}
    /\ owed' = IF owed = "none" THEN "other" ELSE "none"
    /\ UNCHANGED <<codebook, listed, damaged, merge, reason>>

\* The codebook is lost while nobody is clearing anything.
Damage ==
    /\ listed
    /\ owed # "this"
    /\ codebook
    /\ codebook' = FALSE
    /\ damaged' = TRUE
    /\ UNCHANGED <<listed, owed, merge, reason>>

\* The merge takes its snapshot.
MergeBegin ==
    /\ merge.phase = "idle"
    /\ merge' = [phase |-> "open", codebook |-> codebook, owed |-> owed,
                 damage |-> damaged, listed |-> listed]
    /\ UNCHANGED <<codebook, listed, owed, damaged, reason>>

\* Whether the record `record` says a reindex is clearing this index.
Rebuilds(record) ==
    \/ record = "this"
    \/ ~SkipsStopped /\ record = "stopped"
    \/ ~AsksWhichIndex /\ record = "other"

\* Whether the report takes the failed merge for one a clear overtook.
Overtaken ==
    \/ ~MissingIsNotEnough
    \/ LooksForIndex /\ ~listed
    \/ OwedRead = "snapshot" /\ Rebuilds(merge.owed)
    \/ OwedRead = "later" /\ Rebuilds(owed)

\* The merge found no codebook in its snapshot: it fails and is reported.
MergeFails ==
    /\ merge.phase = "open"
    /\ ~merge.codebook
    /\ merge' = [merge EXCEPT !.phase = "reported", !.listed = listed]
    /\ reason' = IF Overtaken THEN "conflict" ELSE "failed"
    /\ UNCHANGED <<codebook, listed, owed, damaged>>

\* Every step, in any order.
Next ==
    \/ DropDefinition
    \/ DropClears
    \/ ReindexClears
    \/ ReindexFinishes
    \/ ReindexStops
    \/ ReindexOfAnother
    \/ Damage
    \/ MergeBegin
    \/ MergeFails

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Promise: a merge that failed on a key a clear removed is a conflict, unless
\* that clear was a reindex's that had stopped, of an index still there.
INV_ClearIsAConflict ==
    (reason # "none" /\ ~merge.damage
        /\ ~(merge.owed = "stopped" /\ merge.listed))
        => reason = "conflict"

\* Promise: a merge that failed on damage, of an index still there that no
\* owed reindex rebuilds, is a failure.
INV_DamageIsAFailure ==
    (reason # "none" /\ merge.damage /\ listed /\ merge.owed # "this")
        => reason = "failed"

\* Promise: a merge that met a stopped reindex, of an index still there, is a
\* failure.
INV_StoppedIsAFailure ==
    (reason # "none" /\ merge.owed = "stopped" /\ merge.listed)
        => reason = "failed"
====
