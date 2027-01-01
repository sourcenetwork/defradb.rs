---- MODULE BackupRestoreFinish ----
\* How an import ends: before it records completion it awaits every active
\* version's unfinished index backfill, and an upload aborted before the end
\* settles the documents whose records already ended, records nothing, and
\* ends with the error the sender reports. However it ends, it then builds the
\* stored views the backup activated, from every document it settled: a view's
\* output is not in the file, so a view nobody builds would answer nothing.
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
  \* | "noViewBuild" (the import ends without building its views)
  \* | "viewBuiltEarly" (it builds them before the last documents settle)
  Bug

\* The documents a file may complete, and their pending spans.
Docs == {1, 2}

VARIABLES
  phase,    \* "running" | "aborted" | "done"
  index,    \* "in_progress" | "built"
  pending,  \* spans whose records ended and have not settled
  settled,  \* spans already settled
  done,     \* records whose span ended at some point
  recorded, \* the archive's completion was recorded
  output,   \* the documents a restored stored view's output holds
  answered  \* the caller was told how the import ended

vars == <<phase, index, pending, settled, done, recorded, output, answered>>

TypeOK ==
  /\ phase \in {"running", "aborted", "done"}
  /\ index \in {"in_progress", "built"}
  /\ pending \subseteq Docs
  /\ settled \subseteq Docs
  /\ done \subseteq Docs
  /\ recorded \in BOOLEAN
  /\ output \subseteq Docs
  /\ answered \in BOOLEAN

Init ==
  /\ phase = "running"
  /\ index = "in_progress"
  /\ pending = {}
  /\ settled = {}
  /\ done = {}
  /\ recorded = FALSE
  /\ output = {}      \* the view is empty until it is built
  /\ answered = FALSE

\* A document's record ends: its span is pending until a merge settles it.
RecordEnds(d) ==
  /\ phase = "running"
  /\ d \in Docs \ done
  /\ done' = done \cup {d}
  /\ pending' = pending \cup {d}
  /\ UNCHANGED <<phase, index, settled, recorded, output, answered>>

\* The index backfill finishes.
BuildIndex ==
  /\ index = "in_progress"
  /\ index' = "built"
  /\ UNCHANGED <<phase, pending, settled, done, recorded, output, answered>>

\* The upload's sender aborts: a correct import settles every pending span,
\* records nothing, and ends with the sender's error. The bugs either drop
\* the settlement or record the archive anyway.
Abort ==
  /\ phase = "running"
  /\ phase' = "aborted"
  /\ settled' = IF Bug = "abortDropsSettle" THEN settled ELSE settled \cup pending
  /\ pending' = {}
  /\ recorded' = IF Bug = "abortRecords" THEN TRUE ELSE recorded
  /\ output' = IF Bug = "viewBuiltEarly" THEN settled ELSE output
  /\ UNCHANGED <<index, done, answered>>

\* The file ends: a correct import waits while a backfill is in progress;
\* with noAwaitBackfill it records while the index is still incomplete.
Finish ==
  /\ phase = "running"
  /\ (Bug = "noAwaitBackfill" \/ index = "built")
  /\ phase' = "done"
  /\ settled' = settled \cup pending
  /\ pending' = {}
  /\ recorded' = TRUE
  /\ output' = IF Bug = "viewBuiltEarly" THEN settled ELSE output
  /\ UNCHANGED <<index, done, answered>>

\* The run is over: the import builds the views it activated from the settled
\* documents, then tells its caller how it ended. The bugs answer without a
\* build, or keep the one made before the last documents settled.
BuildViewsAndAnswer ==
  /\ phase # "running"   \* the run finished or was aborted
  /\ ~answered           \* the caller still waits
  /\ output' = IF Bug \in {"noViewBuild", "viewBuiltEarly"} THEN output ELSE settled
  /\ answered' = TRUE
  /\ UNCHANGED <<phase, index, pending, settled, done, recorded>>

Next ==
  \/ \E d \in Docs : RecordEnds(d)
  \/ BuildIndex
  \/ Abort
  \/ Finish
  \/ BuildViewsAndAnswer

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

\* Once the caller hears that the import ended, a restored stored view holds
\* every document the import settled.
INV_ViewsBuilt ==
  answered => output = settled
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
