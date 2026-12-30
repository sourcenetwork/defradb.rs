------------------------------ MODULE RetryBody -----------------------------
\* A writer can fail after returning a scoped registration. A body error must
\* never lose the abort callback, change its cause, or reach validation or commit.
\* Rust: crates/engine/storage/src/backends/regolith/retry.rs run_attempt
EXTENDS Naturals                                               \* Track exact delivery counts.
CONSTANT Fault                                                 \* Choose a broken cleanup path.
VARIABLES phase, body, validation, result, checked, aborts, commits, row \* Body, decision, callback counts and durable data.
vars == <<phase,body,validation,result,checked,aborts,commits,row>> \* Entire state.
Init == /\ phase = "body" /\ body \in {"caller", "storage", "ok"} \* Return a scope, then one body result.
        /\ validation \in {"ok", "refused"}                     \* A validator may reject an otherwise valid attempt.
        /\ result = "pending" /\ checked = 0 /\ aborts = 0       \* Nothing dispatched before body return.
        /\ commits = 0 /\ row = FALSE                           \* One write is staged, not committed.
Decide == /\ phase = "body" /\ phase' = "finish"                \* Only successful bodies reach validation.
          /\ checked' = IF body = "ok" \/ Fault = "check" THEN 1 ELSE 0 \* Skip validation on body errors.
          /\ result' = IF body = "ok" THEN validation ELSE IF Fault = "cause" THEN "refused" ELSE body \* Preserve the original error.
          /\ UNCHANGED <<body,validation,aborts,commits,row>>    \* The decision precedes callbacks.
Dispatch == /\ phase = "finish" /\ phase' = "done"             \* Choose one outcome.
            /\ row' = (result = "ok" \/ Fault = "write")        \* No commit after rejection.
            /\ commits' = IF row' THEN 1 ELSE 0                 \* One success callback only after commit.
            /\ aborts' = IF row' \/ (body # "ok" /\ Fault = "lost") THEN 0 ELSE IF Fault = "double" THEN 2 ELSE 1 \* Drain once.
            /\ UNCHANGED <<body,validation,result,checked>>     \* Return the cause unchanged.
Next == Decide \/ Dispatch                                     \* No more work after the outcome.
\* A failed body must never run the success side or omit the abort side.
INV_Body == phase = "done" =>                                 \* Compare counts to the original choices.
    /\ result = (IF body = "ok" THEN validation ELSE body)      \* Neither failure class is replaced.
    /\ checked = (IF body = "ok" THEN 1 ELSE 0)                 \* Validation follows success only.
    /\ row = (body = "ok" /\ validation = "ok")                 \* Commit only an accepted write.
    /\ commits = (IF row THEN 1 ELSE 0)                         \* One commit callback on success.
    /\ aborts = (IF row THEN 0 ELSE 1)                          \* One abort callback otherwise.
Spec == Init /\ [][Next]_vars                                  \* Wait for pending callbacks if necessary.
=============================================================================
