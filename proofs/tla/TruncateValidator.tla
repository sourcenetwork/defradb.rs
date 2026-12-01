-------------------- MODULE TruncateValidator --------------------
\* A caller asks its embedder before removing a collection's rows.
\* Rust: crates/engine/query/src/runner/prepare.rs prepare_mutations asks on the caller;
\* crates/engine/query/src/runner/mutation.rs authorize_truncate checks its exact memo before removal.
EXTENDS Naturals, TLC \* Numbers count calls; TLC checks the finite choices.
CONSTANT Bypass \* The RED run plants the old early-return bypass.
CONSTANT EarlyRoute \* Another RED run sends preparation onto a database worker.
CONSTANT RepeatAsk \* A RED run ignores the prepared approval and asks again.
VARIABLES phase, accepted, calls, removed, onWorker, callbackOnWorker \* Track placement too.
vars == <<phase, accepted, calls, removed, onWorker, callbackOnWorker>> \* All request state.
Init == /\ phase = "start" \* No validation has happened yet.
        /\ accepted \in BOOLEAN \* The embedder may accept or refuse.
        /\ calls = 0 \* No callback has run.
        /\ removed = FALSE \* All data is still present.
        /\ onWorker = FALSE \* The caller owns preparation.
        /\ callbackOnWorker = FALSE \* No misplaced callback has happened.
Ask == /\ (phase = "start" \/ (RepeatAsk /\ phase = "decided" /\ calls < 2)) \* Only the mutant repeats.
       /\ phase' = "decided" \* The callback finishes before removal.
       /\ calls' = calls + 1 \* Count every callback, including a mutant's repeat.
       /\ callbackOnWorker' = onWorker \* Remember where the callback ran.
       /\ UNCHANGED <<accepted, removed, onWorker>> \* Asking cannot remove rows.
Route == /\ ~onWorker \* The request crosses the worker boundary just once.
         /\ (phase = "decided" \/ EarlyRoute) \* Preparation must precede routing.
         /\ onWorker' = TRUE \* Execution now belongs to the worker.
         /\ UNCHANGED <<phase, accepted, calls, removed, callbackOnWorker>> \* Routing does no work.
Finish == /\ phase = "decided" \* Removal waits for the decision.
          /\ onWorker \* The database worker performs removal.
          /\ phase' = "done" \* There is no second callback or attempt.
          /\ removed' = (accepted \/ Bypass) \* The mutant ignores refusal.
          /\ UNCHANGED <<accepted, calls, onWorker, callbackOnWorker>> \* The decision is final.
Next == Ask \/ Route \/ Finish \* Preparation, routing, then execution.
Spec == Init /\ [][Next]_vars \* A completed request may remain still.
INV_RefusalPreservesRows == removed => accepted \* Refusal never removes data.
INV_OnceBeforeRemoval == removed => calls = 1 \* Removal follows one callback.
INV_CallbackOnce == calls <= 1 \* Even a refusing callback is never asked twice.
INV_CallerPreparation == ~callbackOnWorker \* No callback occupies a database worker.
=================================================================
