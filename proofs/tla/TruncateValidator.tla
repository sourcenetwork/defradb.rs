-------------------- MODULE TruncateValidator --------------------
\* A caller asks its embedder before removing a collection's rows.
\* Rust: crates/engine/query/src/runner/prepare.rs prepare_mutations asks on the caller;
\* crates/engine/query/src/runner/mutation.rs authorize_truncate checks its exact memo before removal;
\* crates/engine/query/src/access_hooks/write.rs WriteValidationInput::prepared_request encodes the key.
EXTENDS Naturals, TLC \* Numbers count calls; TLC checks the finite choices.
CONSTANT Bypass \* The RED run plants the old early-return bypass.
CONSTANT EarlyRoute \* Another RED run sends preparation onto a database worker.
CONSTANT RepeatAsk \* A RED run ignores the prepared approval and asks again.
CONSTANT OmitSelection \* A RED run drops the effective filter from the approval key.
CONSTANT AskForExplain \* A RED run asks about an explained truncate that cannot run.
VARIABLES phase, accepted, calls, removed, onWorker, callbackOnWorker, explained, approved, attempted \* Track placement, execution plan and selection.
vars == <<phase, accepted, calls, removed, onWorker, callbackOnWorker, explained, approved, attempted>> \* All request state.
Init == /\ phase = "start" \* No validation has happened yet.
        /\ accepted \in BOOLEAN \* The embedder may accept or refuse.
        /\ calls = 0 \* No callback has run.
        /\ removed = FALSE \* All data is still present.
        /\ onWorker = FALSE \* The caller owns preparation.
        /\ callbackOnWorker = FALSE \* No misplaced callback has happened.
        /\ explained \in BOOLEAN \* The caller may ask to explain rather than truncate.
        /\ approved = "narrow" \* The callback is asked about just a subset of rows.
        /\ attempted = "narrow" \* Initially the attempt has the same selection.
Ask == /\ (phase = "start" \/ (RepeatAsk /\ phase = "decided" /\ calls < 2)) \* Only the mutant repeats.
       /\ (~explained \/ AskForExplain) \* An explained truncate is not executable.
       /\ phase' = "decided" \* The callback finishes before removal.
       /\ calls' = calls + 1 \* Count every callback, including a mutant's repeat.
       /\ callbackOnWorker' = onWorker \* Remember where the callback ran.
       /\ UNCHANGED <<accepted, removed, onWorker, explained, approved, attempted>> \* Asking cannot remove rows or change the plan or filters.
Route == /\ ~onWorker \* The request crosses the worker boundary just once.
         /\ (phase = "decided" \/ EarlyRoute) \* Preparation must precede routing.
         /\ onWorker' = TRUE \* Execution now belongs to the worker.
         /\ UNCHANGED <<phase, accepted, calls, removed, callbackOnWorker, explained, approved, attempted>> \* Routing does no work.
Finish(selection) == /\ phase = "decided" \* Removal waits for the decision.
          /\ onWorker \* The database worker performs removal.
          /\ ~explained \* Execution rejects explained truncate even if preparation asked.
          /\ (selection = approved \/ OmitSelection) \* Approvals match the exact selection unless the key dropped it.
          /\ phase' = "done" \* There is no second callback or attempt.
          /\ attempted' = selection \* Remember which filter used the approval.
          /\ removed' = (accepted \/ Bypass) \* The mutant ignores refusal.
          /\ UNCHANGED <<accepted, calls, onWorker, callbackOnWorker, explained, approved>> \* The decision is final.
Next == Ask \/ Route \/ (\E selection \in {"narrow", "whole"}: Finish(selection)) \* An attempt can use the original filter or a wider one.
Spec == Init /\ [][Next]_vars \* A completed request may remain still.
INV_RefusalPreservesRows == removed => accepted \* Refusal never removes data.
INV_OnceBeforeRemoval == removed => calls = 1 \* Removal follows one callback.
INV_CallbackOnce == calls <= 1 \* Even a refusing callback is never asked twice.
INV_CallerPreparation == ~callbackOnWorker \* No callback occupies a database worker.
INV_ExactSelectionApproval == removed => attempted = approved \* No selection can use a different filter's approval.
INV_NoExplainCallback == explained => calls = 0 \* A truncate that cannot be explained never asks the callback.
=================================================================
