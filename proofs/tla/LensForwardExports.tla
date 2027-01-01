--------------------------- MODULE LensForwardExports ---------------------------
\* A caller registers a pipeline under a generated or supplied ID.
\* Every stage needs memory and the function chosen for a forward call.
\* Never publish a broken stage or require an unused reverse function.
\* A failed migration must not create a listing. An already committed config
\* stays known for retry even when its runtime registration fails.
\* Rust: crates/foundation/lens/src/wasm.rs
\* `compile_modules`, `validate_forward_exports`, `add`, `add_with_id`
\* Rust: crates/database/db/src/definition/migration/committed_lenses.rs
\* `CommittedLensStore::add_with_id`, `register_committed_lens`, `owe`
CONSTANT Fault                                                       \* Each red run breaks one registration rule.
VARIABLES phase, named, inverted, memory, normal, reverse, visible, listed, durable, owed \* Runtime and committed observations.
vars == <<phase,named,inverted,memory,normal,reverse,visible,listed,durable,owed>> \* Follow one registration attempt.
Kinds == {"missing", "kind", "signature", "usable"}                   \* Distinguish absent, non-function, malformed and valid entries.
Init == /\ phase = "check" /\ named \in BOOLEAN                         \* Use a supplied or a generated ID.
        /\ durable \in (IF named THEN BOOLEAN ELSE {FALSE})           \* Only a named ID can be restored from a committed config.
        /\ owed = FALSE                                              \* No failed attempt has been recorded.
        /\ memory \in BOOLEAN /\ inverted \in BOOLEAN                  \* The second module may reverse its usual direction.
        /\ normal \in Kinds /\ reverse \in Kinds                       \* Test both exports independently.
        /\ visible = FALSE /\ listed = FALSE                          \* A valid first stage has not published anything yet.
Chosen == IF inverted /\ Fault # "direction" THEN reverse ELSE normal   \* Reverse the choice for an inverted stage.
FunctionOK == Chosen = "usable" \/ Chosen = Fault                     \* A broken check may accept one invalid shape.
Allow == (memory \/ Fault = "memory") /\ FunctionOK                     \* Every call needs guest memory.
         /\ (Fault # "extra" \/ (normal = "usable" /\ reverse = "usable")) \* Do not require both directions.
Next == /\ phase = "check" /\ phase' = "done"                          \* Finish checking the last stage before returning.
        /\ visible' = (Allow \/ (named /\ Fault = "named"))             \* Both registration methods enforce the same rule.
        /\ owed' = (~Allow /\ named /\                                \* A failed registration may need a retry.
                     ((durable /\ Fault # "lost") \/ Fault = "owe"))  \* Only committed configs create an obligation.
        /\ listed' = (Allow \/ owed' \/ Fault = "partial")            \* The list combines runtime and owed registrations.
        /\ UNCHANGED <<named, inverted, memory, normal, reverse, durable>> \* Registration cannot commit a config.
\* Check both public views against the selected function and memory requirements.
INV_Exports == phase = "done" =>                                      \* Observe the result once the caller returns.
    LET good == memory /\ (IF inverted THEN reverse ELSE normal) = "usable"  \* Only one orientation will run forward.
    IN /\ visible = good                                              \* An invalid pipeline is not runnable.
       /\ listed = (good \/ durable)                                  \* Only a committed config can stay listed after failure.
       /\ owed = (durable /\ ~good)                                   \* Preserve precisely the retries a commit requires.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
