---- MODULE BackupCacheRestore ----
\* On a successful build, crates/database/db/src/backup/car_import/run.rs
\* must not acknowledge completion with a stale materialized view.
EXTENDS Naturals
CONSTANT Timing \* Each run chooses when the cache reads the document.
Schedule == CASE Timing = "early" -> <<"refresh", "merge", "ack">> \* Empty source.
              [] Timing = "late" -> <<"merge", "ack", "refresh">> \* Premature completion.
              [] OTHER -> <<"merge", "refresh", "ack">> \* Correct order.
VARIABLES step, rows \* Count completed operations and visible cached rows.
vars == <<step, rows>> \* These two numbers describe the restore.
Init == step = 0 /\ rows = 0 \* Start with an empty node.
Next ==
  \/ /\ step < 3 \* Merge, refresh and acknowledgement are the three operations.
     /\ step' = step + 1 \* Complete the next operation.
     /\ rows' = CASE Schedule[step + 1] = "refresh" -> \* Read the source now.
                      IF Schedule[1] = "merge" THEN 1 ELSE 0 \* Only a prior merge supplies a row.
                  [] OTHER -> rows \* Neither merging nor recording changes the cache.
  \/ /\ step = 3 \* The stream ended.
     /\ UNCHANGED vars \* No more writes.
Spec == Init /\ [][Next]_vars \* Follow this schedule from an empty node.
\* At the instant completion becomes visible the cached row must already exist.
Fresh == step = 0 \/ (Schedule[step] = "ack" => rows = 1)
====
