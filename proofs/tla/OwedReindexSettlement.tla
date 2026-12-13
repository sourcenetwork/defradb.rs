-------------------- MODULE OwedReindexSettlement --------------------
\* An off-version merge across a lens owes a rebuild for an ordered, vector
\* or full-text index, but not for encrypted indexes alone. One settler owns
\* the collection until its work ends.
\* A newer merge keeps its token owed; failures and crashes keep debt durable.
\* Rust: crates/database/db/src/merge/merge_handler/stale_version.rs,
\* owe_reindex_off_active_version queues work only after a durable commit.
\* Rust: crates/database/db/src/definition/migration/reindex/owed.rs,
\* DB::settle_owed_reindex owns one turn, releases it, then re-reads durable debt.
\* Rust: crates/database/db/src/definition/migration/reindex/settlement.rs,
\* Settlements::for_collection shares ownership between callers and maintenance.
\* Rust: crates/database/db/src/definition/migration/reindex/task.rs,
\* DB::take_reindex_turns and DB::settle_requested_reindex take requests and back off failures.
\* A sweep below represents an eligible retry deadline, not each timer tick.
EXTENDS Naturals, TLC \* We use numbers, booleans, and TLC's finite-state checker.
\* Each red run disables a guard below or overrides Managed to change which
\* index lists the merge treats as requiring a rebuild.
CONSTANTS Exclusive, KeepNewer, RespectBackoff, Rearm
VARIABLES token, owed, running, captured, completed, ready, hotRetry, pending, checking \* Debt, ownership, backoff and wakes.
\* The entire state is durable debt plus the volatile rebuild owner.
vars == <<token, owed, running, captured, completed, ready, hotRetry, pending, checking>>
\* Initially no merge has committed and nobody rebuilds.
Init == /\ token = 0 /\ owed = 0 /\ running = 0 /\ captured = 0 /\ completed = 0
        /\ ready = TRUE /\ hotRetry = FALSE \* The first attempt need not wait for a sweep.
        /\ pending = FALSE /\ checking = FALSE \* No wake or release check is outstanding.
\* The active definition lists ordered and vector indexes together and full-text ones separately.
Managed == {"Indexes", "FullTextIndexes"} \* The two lists checked by owe_reindex_off_active_version.
\* A live off-version merge across a lens sees one validated active definition.
Merge == /\ token < 3 \* Bound the number of merges needing a fresh rebuild.
         /\ \E lists \in SUBSET {"Indexes", "FullTextIndexes", "EncryptedIndexes"} :
              /\ token' = IF "Indexes" \in lists \/ "FullTextIndexes" \in lists
                          THEN token + 1 ELSE token \* Count merges needing work independently of the guard.
              /\ IF lists \cap Managed # {} \* Did the merge recognize a nonempty managed list?
                 THEN /\ owed' = token + 1 \* Commit a fresh record with the document.
                      /\ pending' = TRUE \* Queue a wake for this collection after commit.
                 ELSE UNCHANGED <<owed, pending>> \* No managed indexes: leave any earlier work alone.
         /\ UNCHANGED <<running, captured, completed, ready, hotRetry, checking>> \* A merge does not start a rebuild.
\* Only an idle collection may start; the red switch removes that guard.
Start == /\ pending /\ owed # 0 /\ (IF Exclusive THEN running = 0 ELSE running < 2)
         /\ (RespectBackoff => ready) \* A failed collection waits for maintenance.
         /\ running' = running + 1 /\ captured' = owed \* One owner captures the latest durable token.
         /\ hotRetry' = (hotRetry \/ ~ready) \* Remember any attempt that skipped backoff.
         /\ pending' = FALSE \* The drain has taken the request.
         /\ UNCHANGED <<token, owed, completed, ready, checking>> \* Starting work does not clear debt.
\* Maintenance can take a request while a schema caller owns the collection.
TakeBusy == /\ pending /\ running > 0 /\ pending' = FALSE
            /\ UNCHANGED <<token, owed, running, captured, completed, ready, hotRetry, checking>> \* The owner has not finished.
\* Completion clears only its captured token, never a later merge's debt.
Finish == /\ running > 0 /\ running' = running - 1
          /\ completed' = captured \* Only the captured token has been rebuilt.
          /\ owed' = IF KeepNewer /\ owed # captured THEN owed ELSE 0 \* Only matching debt is cleared.
          /\ checking' = TRUE \* The released owner still owes a fresh debt read.
          /\ UNCHANGED <<token, captured, ready, hotRetry, pending>> \* Completion does not invent a merge.
\* After releasing ownership, any remaining debt gets another turn without a sweep.
Check == /\ checking /\ checking' = FALSE
         /\ pending' = (pending \/ (Rearm /\ owed # 0)) \* Do not discard a wake already queued independently.
         /\ UNCHANGED <<token, owed, running, captured, completed, ready, hotRetry>> \* This only schedules work.
\* A failed or cancelled owner leaves its durable token for the next sweep.
Fail == /\ running > 0 /\ running' = 0
        /\ ready' = FALSE \* Requests alone cannot immediately retry this failure.
        /\ UNCHANGED <<token, owed, captured, completed, hotRetry, pending, checking>> \* Debt survives failure.
\* A sweep, schema change, or reopening permits another attempt after failure.
Sweep == /\ ready' = TRUE
         /\ pending' = (owed # 0 \/ pending) \* A sweep discovers durable debt even if the wake was lost.
         /\ UNCHANGED <<token, owed, running, captured, completed, hotRetry, checking>> \* Waking maintenance changes no debt.
\* A retry is another Start; the finite model permits arbitrary failures.
Next == Merge \/ Start \/ TakeBusy \/ Finish \/ Check \/ Fail \/ Sweep
\* No collection ever has two concurrent rebuilds.
OneRebuild == running <= 1
\* A token not yet rebuilt remains durable and therefore re-armed.
NewerRetained == token <= completed \/ owed = token
\* A merge with no managed indexes cannot issue a fresh rebuild token.
NoSpuriousDebt == owed <= token
\* Healthy debt always has an owner, a pending wake, or a release check to re-arm it.
NoLostWake == (ready /\ owed # 0) => (running > 0 \/ pending \/ checking)
\* Requests from a merge storm cannot retry a failed rebuild before a sweep.
NoHotRetry == ~hotRetry
\* With finite input and eventual successful storage, periodic retries settle debt.
Settles == (owed # 0) ~> (owed = 0)
\* Fair starts model maintenance; fair finishes model eventual storage recovery.
Spec == Init /\ [][Next]_vars /\ WF_vars(Sweep) /\ SF_vars(Start) /\ SF_vars(Finish) /\ WF_vars(Check)
=====================================================================
