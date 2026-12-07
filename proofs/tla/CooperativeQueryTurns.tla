---- MODULE CooperativeQueryTurns ----
\* A scan or a transaction owner has a line of ready work. After a slice it
\* pauses so another runnable task can run. It resumes at the same place.
\* Rust: ScanNode::next in crates/engine/query/src/plan/scan.rs,
\* IndexScanNode::next in crates/engine/query/src/plan/index_scan.rs,
\* DocStream::next_with_budget in crates/engine/query/src/doc_stream.rs,
\* the index and collection stream loops that implement it, the per-entry
\* collect_all_with_budget path used by non-stream index scan collection in
\* crates/engine/storage/src/index/iterator.rs, and own in
\* crates/database/db/src/txn/owner/actor.rs.

\* Natural numbers count the work completed in each poll.
EXTENDS Naturals
\* Use a small slice and a line long enough to need more than one pause.
CONSTANTS Slice, Total, Pause
\* Count completed steps, steps in this poll, and whether the task paused.
VARIABLES done, used, paused
\* The task starts at the head of the line with a fresh slice.
Init == /\ done = 0
        /\ used = 0
        /\ paused = FALSE
\* Only a running task can do the next step, and only while work remains.
Step == /\ ~paused
        /\ done < Total
        \* A ready step cannot run when this poll has spent its slice.
        /\ (~Pause \/ used < Slice)
        /\ done' = done + 1
        /\ used' = used + 1
        /\ UNCHANGED paused
\* A spent slice gives up the worker without advancing the work.
Yield == /\ Pause /\ ~paused /\ used = Slice
         /\ paused' = TRUE
         /\ UNCHANGED <<done, used>>
\* The next poll can resume at the same place with a fresh slice.
Resume == /\ paused
           /\ paused' = FALSE /\ used' = 0
           /\ UNCHANGED done
\* A task can do a step, pause, resume, or stay finished.
Next == Step \/ Yield \/ Resume \/ (done = Total /\ UNCHANGED <<done, used, paused>>)
\* One poll never processes more ready steps than its slice.
INV_BoundedPoll == used <= Slice
====
