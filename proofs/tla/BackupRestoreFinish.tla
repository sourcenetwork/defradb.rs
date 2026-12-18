---- MODULE BackupRestoreFinish ----
\* How an import ends: before it records completion it awaits every active
\* version's unfinished index backfill, and an upload aborted before the end
\* settles the documents whose records already ended, records nothing, and
\* ends with the error the sender reports.
\*
\* State: two documents may have their records end (they are then pending
\* until their batch settles), some spans may already be settled, an index
\* backfill is either in progress or built, and the run is running, aborted
\* or done. Once it is done or aborted it stays so; the archive is recorded
\* only by a finished run that awaited the backfill, and an aborted run
\* settles every document whose record ended without recording anything.
EXTENDS Naturals, FiniteSets

CONSTANTS
  \* Planted bugs: "none" | "noAwaitBackfill" | "abortDropsSettle" | "abortRecords"
  Bug

\* The documents a file may complete, and their pending spans.
Docs == {1, 2}

VARIABLES
  phase,    \* "running" | "aborted" | "done"
  index,    \* "in_progress" | "built"
  pending,  \* spans whose records ended and have not settled
  settled,  \* spans already settled
  done,     \* records whose span ended at some point
  recorded  \* the archive's completion was recorded

vars == <<phase, index, pending, settled, done, recorded>>

TypeOK ==
  /\ phase \in {"running", "aborted", "done"}
  /\ index \in {"in_progress", "built"}
  /\ pending \subseteq Docs
  /\ settled \subseteq Docs
  /\ done \subseteq Docs
  /\ recorded \in BOOLEAN

Init ==
  /\ phase = "running"
  /\ index = "in_progress"
  /\ pending = {}
  /\ settled = {}
  /\ done = {}
  /\ recorded = FALSE

\* A document's record ends: its span is pending until a merge settles it.
RecordEnds(d) ==
  /\ phase = "running"
  /\ d \in Docs \ done
  /\ done' = done \cup {d}
  /\ pending' = pending \cup {d}
  /\ UNCHANGED <<phase, index, settled, recorded>>

\* The index backfill finishes.
BuildIndex ==
  /\ index = "in_progress"
  /\ index' = "built"
  /\ UNCHANGED <<phase, pending, settled, done, recorded>>

\* The upload's sender aborts: a correct import settles every pending span,
\* records nothing, and ends with the sender's error. The bugs either drop
\* the settlement or record the archive anyway.
Abort ==
  /\ phase = "running"
  /\ phase' = "aborted"
  /\ settled' = IF Bug = "abortDropsSettle" THEN settled ELSE settled \cup pending
  /\ pending' = {}
  /\ recorded' = IF Bug = "abortRecords" THEN TRUE ELSE recorded
  /\ UNCHANGED <<index, done>>

\* The file ends: a correct import waits while a backfill is in progress;
\* with noAwaitBackfill it records while the index is still incomplete.
Finish ==
  /\ phase = "running"
  /\ (Bug = "noAwaitBackfill" \/ index = "built")
  /\ phase' = "done"
  /\ settled' = settled \cup pending
  /\ pending' = {}
  /\ recorded' = TRUE
  /\ UNCHANGED <<index, done>>

Next ==
  \/ \E d \in Docs : RecordEnds(d)
  \/ BuildIndex
  \/ Abort
  \/ Finish

Spec == Init /\ [][Next]_vars

\* A recorded archive had its awaited backfill built first.
INV_RecordAfterBackfill ==
  recorded => index = "built"

\* An aborted import never records the archive.
INV_AbortedUnrecorded ==
  phase = "aborted" => ~recorded

\* Every document whose record ended before the run ended is settled when it
\* ends, whether the run finished or was aborted.
INV_CompletedSettled ==
  phase # "running" => done \subseteq settled
====
cat > proofs/tla/MC_BackupRestoreFinish_Green.cfg <<'EOF'
\* run-all: BackupRestoreFinish.tla GREEN
\* GREEN: the run settles spans, awaits an unfinished backfill before recording
\* completion, and settles completed spans without recording when aborted
SPECIFICATION Spec
CONSTANT Bug = "none"
INVARIANT TypeOK
INVARIANT INV_RecordAfterBackfill
INVARIANT INV_AbortedUnrecorded
INVARIANT INV_CompletedSettled
CHECK_DEADLOCK FALSE
