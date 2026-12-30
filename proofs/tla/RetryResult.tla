--------------------------- MODULE RetryResult ---------------------------
\* A transaction caller can request a type different from the attempt’s result.
\* The store must never commit that body or run its hooks, commit a losing try,
\* or discard a correctly typed winner. A competing writer keeps its own write.
\* Rust: crates/engine/storage/src/corekv/transact.rs transact, Checked::run
EXTENDS Naturals                                                     \* Count committed hooks, not attempts.
CONSTANT Fault                                                       \* Break a single transaction rule.
VARIABLES phase, matches, race, key, hooks, result, tried                    \* Track the independent writer and this attempt.
vars == <<phase, matches, race, key, hooks, result, tried>>                  \* A staged write is not visible yet.
Init == /\ phase = "body" /\ matches \in BOOLEAN /\ race \in BOOLEAN   \* Test each result type with and without contention.
        /\ key = (IF race THEN "other" ELSE "empty") /\ hooks = 0 /\ result = "pending" \* A rival may already have won.
        /\ tried = FALSE                                              \* No attempt has finished yet.
Run == /\ phase \in {"body", "retry"}                               \* A successful retry has a fresh read view.
       /\ LET allowed == matches \/ Fault = "late"                    \* Check before returning success to the engine.
              lost == race /\ phase = "body" /\ Fault # "conflict"   \* A first valid attempt may have to re-run.
              won == allowed /\ ~lost /\ Fault # "drop"              \* Only the final matching try commits.
          IN /\ phase' = IF allowed /\ lost THEN "retry" ELSE "done" \* A mismatch stops without retrying.
             /\ key' = IF won THEN "mine" ELSE key                     \* Aborting cannot undo the competing writer.
             /\ hooks' = IF won \/ Fault = "hooks" THEN hooks + 1 ELSE hooks \* Only a commit publishes work.
             /\ result' = IF ~matches THEN "error" ELSE IF lost THEN "pending" ELSE "value" \* The typed return.
             /\ tried' = (tried \/ lost)                              \* Remember a conflict across the retry.
       /\ UNCHANGED <<matches, race>>                                 \* The requested type stays fixed.
Next == Run                                                           \* Finish or re-run after a conflict.
\* A mismatch cannot publish, and a losing attempt leaves the rival's value intact.
INV_Commit == /\ (phase = "retry" => key = "other" /\ hooks = 0)      \* A retry starts without previous effects.
              /\ (phase = "done" => /\ hooks = (IF matches THEN 1 ELSE 0) \* No missing or extra hook.
                                    /\ result = (IF matches THEN "value" ELSE "error") \* Report the checked type.
                                    /\ key = (IF matches THEN "mine" ELSE IF race THEN "other" ELSE "empty")) \* Preserve unrelated writes.
              /\ (phase = "done" /\ matches /\ race => tried)         \* A real conflict needs a retry.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
