---------------------------- MODULE HookBoundary ----------------------------
\* A writer runs a hook after commit. Construction and polling can each unwind.
\* A panic must never cancel dispatch, skip a later callback or reverse the write.
\* Rust: crates/engine/storage/src/backends/regolith/post_commit.rs PostCommit::committed, run_hook
EXTENDS Naturals                                               \* Count reports and callbacks.
CONSTANT Fault                                                 \* Choose a broken panic boundary.
VARIABLES phase, hook, reports, cancelled, durable, later, sync  \* Outcome of one durable write.
vars == <<phase,hook,reports,cancelled,durable,later,sync>>      \* Complete state.
Init == /\ phase = "factory" /\ hook \in {"factory", "poll", "normal"} \* One fault at most.
        /\ durable = TRUE /\ cancelled = FALSE                   \* Receipt already established.
        /\ reports = 0 /\ later = 0 /\ sync = 0                  \* No callbacks yet.
Run == /\ phase \in {"factory", "poll"}                        \* Both stages must be protected.
       /\ LET panic == hook = phase IN                         \* Fail only at the chosen point.
          /\ cancelled' = (panic /\ Fault = phase)             \* An escaped panic drops the receipt guard.
          /\ reports' = IF panic /\ ~cancelled' THEN 1 ELSE 0   \* Record panic, not cancellation.
          /\ durable' = ~(panic /\ Fault = "undo")              \* Never revoke a successful commit.
          /\ phase' = IF cancelled' THEN "done" ELSE IF ~panic /\ phase = "factory" THEN "poll" ELSE "next" \* Skip polling only when construction failed.
       /\ UNCHANGED <<hook,later,sync>>                         \* Other work remains queued.
Later == /\ phase = "next" /\ phase' = "sync"                  \* Run the next ordered hook.
         /\ later' = IF Fault = "skip" THEN 0 ELSE 1            \* It must run despite a panic.
         /\ UNCHANGED <<hook,reports,cancelled,durable,sync>>   \* No change to the first outcome.
Sync == /\ phase = "sync" /\ phase' = "done"                   \* Finish receipt processing first.
        /\ sync' = IF Fault = "twice" THEN 2 ELSE 1             \* Run the ordinary callback once.
        /\ UNCHANGED <<hook,reports,cancelled,durable,later>>   \* End the dispatch.
Next == Run \/ Later \/ Sync                                     \* No work remains after completion.
\* A hook panic must never be mistaken for cancellation or truncate the ordered sequence.
INV_Hooks == phase = "done" =>                                \* Check durable effects after the return.
    /\ durable /\ ~cancelled /\ later = 1 /\ sync = 1            \* Both later callbacks still ran once.
    /\ reports = (IF hook = "normal" THEN 0 ELSE 1)             \* Exactly one report for either panic.
Spec == Init /\ [][Next]_vars                                  \* A pending future may stutter.
=============================================================================
