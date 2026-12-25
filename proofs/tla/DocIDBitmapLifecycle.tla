---- MODULE DocIDBitmapLifecycle ----
\* A reused root retains rows. A whole-version patch may disable the root,
\* then a create runs while disabled, then a leaf patch enables it again.
\* A collection can also be added again on that root, with or without the flag,
\* while an older version of it survives: every version takes the new flag.
\* A peer's successor definition may also be merged while a patch flips the
\* flag: version 2 is the one being written, and it takes the flag of version 1.
\* A built bitmap must never hide retained or newly created rows.
\* Rust: crates/database/db/src/collection/ops/create.rs create_collection_with_txn;
\* docid/bitmap.rs restart_root (re-adding on a root that already exists);
\* definition/patch/docid_bitmap.rs apply_docid_bitmap_to_every_version; docid/bitmap.rs count_in_txn;
\* merge/merge_handler/definition.rs process_collection_definition_delta_merge (Merge).
EXTENDS Naturals, FiniteSets
\* Each switch removes one safeguard, with its own RED configuration.
CONSTANTS GuardReusedRoot, PropagateWholeVersion, CleanupWholeVersion,
          ClearPlainReadd, PropagateReadd, RereadFlagInWrite
\* Three paths isolate re-add initialization, disable/create/enable, and a
\* definition merge that a flag patch overtakes.
VARIABLES path, step, rows, bitmap, built, flags
\* Start with one retained row, a matching bitmap, and two enabled versions.
Init == /\ path \in {"reuse", "patch", "sync"} /\ step = 0
        /\ rows = {1} /\ bitmap = {1} /\ built = TRUE
        /\ flags = [version \in {1,2} |-> TRUE]
\* A re-add drops the old bitmap whatever its own flag, never publishes an
\* empty one over the root's rows, and gives its flag to every version.
Reuse == /\ path = "reuse" /\ step = 0
         /\ \E flag \in BOOLEAN : \* The new definition may carry the directive or not.
              /\ flags' = IF PropagateReadd THEN [v \in {1,2} |-> flag]
                           ELSE [flags EXCEPT ![1] = flag]
              /\ bitmap' = IF flag \/ ClearPlainReadd THEN {} ELSE bitmap
              /\ built' = IF flag THEN ~GuardReusedRoot
                           ELSE IF ClearPlainReadd THEN FALSE ELSE built
         /\ step' = 1 /\ UNCHANGED <<path, rows>>
\* A whole-version disable must reach every version and clear the marker.
Disable == /\ path = "patch" /\ step = 0
           /\ flags' = IF PropagateWholeVersion THEN [v \in {1,2} |-> FALSE]
                        ELSE [flags EXCEPT ![1] = FALSE]
           /\ built' = IF CleanupWholeVersion THEN FALSE ELSE built
           /\ bitmap' = IF CleanupWholeVersion THEN {} ELSE bitmap
           /\ step' = 1 /\ UNCHANGED <<path, rows>>
\* A write while disabled changes rows without maintaining the bitmap; while
\* enabled it also marks the new row in the bitmap.
Create == /\ step = 1 /\ rows' = rows \cup {2}
          /\ bitmap' = IF flags[1] THEN bitmap \cup {2} ELSE bitmap
          /\ step' = 2 /\ UNCHANGED <<path, built, flags>>
\* Re-enable through a leaf patch; a rebuild has not happened yet.
Enable == /\ step = 2
          /\ flags' = [v \in {1,2} |-> TRUE] /\ step' = 3
          /\ UNCHANGED <<path, rows, bitmap, built>>
\* The merge read the predecessor while the flag was on (Init). A patch may turn
\* the flag off before the merge opens its write transaction; the synced version
\* is not stored yet, so the patch only reaches version 1 and clears the bitmap.
\* The write transaction then stores version 2 with the flag it reads there.
\* Without that read it stores the flag it saw first. A patch that commits after
\* that read makes the write conflict and run again, so the two are one step.
Merge == /\ path = "sync" /\ step = 0
         /\ \E now \in BOOLEAN : \* The flag on version 1 when the write begins.
              /\ flags' = [flags EXCEPT ![1] = now,
                            ![2] = IF RereadFlagInWrite THEN now ELSE flags[1]]
              /\ bitmap' = IF now THEN bitmap ELSE {}
              /\ built' = now
         /\ step' = 1 /\ UNCHANGED <<path, rows>>
\* A request takes any next lifecycle step, then may stutter.
Next == Merge \/ Reuse \/ Disable \/ Create \/ Enable
\* These are all states the lifecycle can reach.
Spec == Init /\ [][Next]_<<path, step, rows, bitmap, built, flags>>
\* Every stored version of a root must agree on its node-local flag.
INV_RootFlag == flags[1] = flags[2]
\* An enabled root's count always agrees with its live rows.
INV_Count == (step = 3) =>
             (IF flags[1] /\ built THEN Cardinality(bitmap) ELSE Cardinality(rows))
               = Cardinality(rows)
====
