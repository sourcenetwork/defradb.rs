-------------------- MODULE OwedReindexSettlement --------------------
\* Merges commit debt. One settler owns the collection until its work ends.
\* A newer merge keeps its token owed; failures and crashes keep debt durable.
\* Rust: crates/database/db/src/merge/merge_handler/stale_version.rs,
\* owe_reindex_off_active_version queues work only after a durable commit.
\* Rust: crates/database/db/src/definition/migration/reindex/owed.rs,
\* DB::settle_owed_reindex owns the collection and re-reads newer debt.
\* Rust: crates/database/db/src/definition/migration/reindex/task.rs,
\* DB::settle_requested_reindexes backs failed collections off until a sweep.
EXTENDS Naturals, TLC \* We use numbers, booleans, and TLC's finite-state checker.
CONSTANTS Exclusive, KeepNewer, RespectBackoff \* Each red run removes one safety guard.
VARIABLES token, owed, running, captured, completed, ready, hotRetry \* Debt, ownership, and failure backoff.
\* The entire state is durable debt plus the volatile rebuild owner.
vars == <<token, owed, running, captured, completed, ready, hotRetry>>
\* Initially no merge has committed and nobody rebuilds.
Init == /\ token = 0 /\ owed = 0 /\ running = 0 /\ captured = 0 /\ completed = 0
        /\ ready = TRUE /\ hotRetry = FALSE \* The first attempt need not wait for a sweep.
\* A committed merge replaces debt with a fresh token.
Merge == /\ token < 3 /\ token' = token + 1 /\ owed' = token + 1
         /\ UNCHANGED <<running, captured, completed, ready, hotRetry>> \* A merge does not start a rebuild.
\* Only an idle collection may start; the red switch removes that guard.
Start == /\ owed # 0 /\ (IF Exclusive THEN running = 0 ELSE running < 2)
         /\ (RespectBackoff => ready) \* A failed collection waits for maintenance.
         /\ running' = running + 1 /\ captured' = owed \* One owner captures the latest durable token.
         /\ hotRetry' = (hotRetry \/ ~ready) \* Remember any attempt that skipped backoff.
         /\ UNCHANGED <<token, owed, completed, ready>> \* Starting work does not clear debt.
\* Completion clears only its captured token, never a later merge's debt.
Finish == /\ running > 0 /\ running' = running - 1
          /\ completed' = captured \* Only the captured token has been rebuilt.
          /\ owed' = IF KeepNewer /\ owed # captured THEN owed ELSE 0 \* A newer token re-arms settlement.
          /\ UNCHANGED <<token, captured, ready, hotRetry>> \* Completion does not invent a merge.
\* A failed or cancelled owner leaves its durable token for the next sweep.
Fail == /\ running > 0 /\ running' = 0
        /\ ready' = FALSE \* Requests alone cannot immediately retry this failure.
        /\ UNCHANGED <<token, owed, captured, completed, hotRetry>> \* Debt survives failure or cancellation.
\* A sweep, schema change, or reopening permits another attempt after failure.
Sweep == /\ ready' = TRUE
         /\ UNCHANGED <<token, owed, running, captured, completed, hotRetry>> \* Waking maintenance changes no debt.
\* A retry is another Start; the finite model permits arbitrary failures.
Next == Merge \/ Start \/ Finish \/ Fail \/ Sweep
\* No collection ever has two concurrent rebuilds.
OneRebuild == running <= 1
\* A token not yet rebuilt remains durable and therefore re-armed.
NewerRetained == token <= completed \/ owed = token
\* Requests from a merge storm cannot retry a failed rebuild before a sweep.
NoHotRetry == ~hotRetry
\* With finite input and eventual successful storage, periodic retries settle debt.
Settles == (owed # 0) ~> (owed = 0)
\* Fair starts model maintenance; fair finishes model eventual storage recovery.
Spec == Init /\ [][Next]_vars /\ WF_vars(Sweep) /\ WF_vars(Start) /\ SF_vars(Finish)
=====================================================================
