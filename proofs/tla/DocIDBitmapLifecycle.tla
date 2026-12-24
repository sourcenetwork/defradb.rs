---- MODULE DocIDBitmapLifecycle ----
\* A reused root retains rows. A whole-version patch may disable the root,
\* then a create runs while disabled, then a leaf patch enables it again.
\* A collection can also be added again on that root, with or without the flag,
\* while an older version of it survives: every version takes the new flag.
\* A built bitmap must never hide retained or newly created rows.
\* Rust: crates/database/db/src/collection/ops/create.rs create_collection_with_txn;
\* docid/bitmap.rs restart_root (re-adding on a root that already exists);
\* definition/patch/docid_bitmap.rs apply_docid_bitmap_to_every_version; docid/bitmap.rs count_in_txn.
EXTENDS Naturals, FiniteSets
\* Each switch removes one safeguard, with its own RED configuration.
CONSTANTS GuardReusedRoot, PropagateWholeVersion, CleanupWholeVersion,
          ClearPlainReadd, PropagateReadd
\* Two paths isolate re-add initialization from disable/create/enable.
VARIABLES path, step, rows, bitmap, built, flags
\* Start with one retained row, a matching bitmap, and two enabled versions.
Init == /\ path \in {"reuse", "patch"} /\ step = 0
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
\* A request takes any next lifecycle step, then may stutter.
Next == Reuse \/ Disable \/ Create \/ Enable
\* These are all states the lifecycle can reach.
Spec == Init /\ [][Next]_<<path, step, rows, bitmap, built, flags>>
\* Every stored version of a root must agree on its node-local flag.
INV_RootFlag == flags[1] = flags[2]
\* An enabled root's count always agrees with its live rows.
INV_Count == (step = 3) =>
             (IF flags[1] /\ built THEN Cardinality(bitmap) ELSE Cardinality(rows))
               = Cardinality(rows)
====
