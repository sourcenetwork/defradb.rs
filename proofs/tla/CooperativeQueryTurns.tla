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
\* One budget also crosses get_by_index_scan in crates/database/db/src/read/doc.rs
\* and get_by_index_scan_with_budget in crates/database/db/src/read/doc/index_scan.rs,
\* get_by_index_scan_inner in crates/database/db/src/read/lensed/autocommit/scan.rs
\* and crates/database/db/src/read/lensed/fetcher/scan.rs, and resolve_in_order
\* in crates/database/db/src/read/index_order.rs. A branch entry and each probe
\* consume the same budget; descending into a branch never replenishes it.

\* Natural numbers count the work completed in each poll.
EXTENDS Naturals, Sequences
\* Use a small slice and a line long enough to need more than one pause.
CONSTANTS Slice, Total, Pause, ChargeEmpty, MaxDepth, ShareNestedBudget
\* done counts total work; used counts charged budget; paused records a yield;
\* steps counts actual work this poll; stack records parent scopes for RED resets.
VARIABLES done, used, paused, steps, stack
\* The task starts at the head of the line with a fresh slice.
Init == /\ done = 0
        /\ used = 0
        /\ paused = FALSE
        \* A new poll has performed no actual work.
        /\ steps = 0
        \* The root starts outside every nested branch.
        /\ stack = <<>>
\* Only a running task can do the next step, and only while work remains.
Step == /\ ~paused
        /\ done < Total
        \* A ready step cannot run when this poll has spent its slice.
        /\ (~Pause \/ used < Slice)
        /\ done' = done + 1
        \* Even a probe with no result consumes one unit; RED omits that charge.
        /\ used' = used + IF ChargeEmpty THEN 1 ELSE 0
        \* Count actual work independently of the budget's accounting.
        /\ steps' = steps + 1
        /\ UNCHANGED <<paused, stack>>
\* Entering a branch charges its setup before starting any of its probes.
Enter == /\ ~paused /\ done < Total /\ Len(stack) < MaxDepth
         \* Branch setup obeys the same per-poll guard as a probe.
         /\ (~Pause \/ used < Slice)
         /\ done' = done + 1 /\ steps' = steps + 1
         \* Remember the parent only to reproduce an incorrect child-budget reset.
         /\ stack' = Append(stack, used + 1)
         \* Production preserves usage; RED hands the child a fresh budget.
         /\ used' = IF ShareNestedBudget THEN used + 1 ELSE 0
         /\ UNCHANGED paused
\* Returning from a child never resets the shared budget or the poll's work count.
Leave == /\ ~paused /\ Len(stack) > 0
         /\ used' = IF ShareNestedBudget THEN used ELSE stack[Len(stack)]
         \* The parent scope becomes current again without doing another probe.
         /\ stack' = SubSeq(stack, 1, Len(stack) - 1)
         /\ UNCHANGED <<done, paused, steps>>
\* A spent slice gives up the worker without advancing the work.
Yield == /\ Pause /\ ~paused /\ used = Slice
         /\ paused' = TRUE
         /\ UNCHANGED <<done, used, steps, stack>>
\* The next poll can resume at the same place with a fresh slice.
Resume == /\ paused
           /\ paused' = FALSE /\ used' = 0
           \* A new poll starts its own count of work performed.
           /\ steps' = 0
           /\ UNCHANGED <<done, stack>>
\* A task can do a step, pause, resume, or stay finished.
Next == Step \/ Enter \/ Leave \/ Yield \/ Resume \/
        \* Finished work may remain unchanged.
        (done = Total /\ UNCHANGED <<done, used, paused, steps, stack>>)
\* One poll never processes more ready steps than its slice.
INV_BoundedPoll == steps <= Slice
====
