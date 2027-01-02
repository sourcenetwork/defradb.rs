--------------------------- MODULE ExplicitTransformId ---------------------------
\* A caller registers two module lists under one explicit transform ID.
\* A retry succeeds without replacing the first list, even if the second differs.
\* Only removal frees the ID. Each number denotes one ordered module list.
\* Rust: crates/foundation/lens/src/store.rs
\* `add_with_id`, `list`, `remove`
\* Rust: crates/foundation/lens/src/wasm.rs
\* `add_with_id`, `list`, `remove`
EXTENDS Naturals                                              \* A positive number denotes a list, zero an absent ID.
CONSTANT Fault                                                \* Change one registration or removal rule.
VARIABLES phase, implementation, incoming, stored, accepted    \* Observe the ID and whether the call succeeded.
vars == <<phase, implementation, incoming, stored, accepted>>   \* Keep the same store through the whole sequence.
Init == /\ phase = "first" /\ stored = 0 /\ accepted = FALSE  \* No caller has registered a transform yet.
        /\ implementation \in {"memory", "wasm"}               \* The two stores share this policy.
        /\ incoming \in {1, 2}                                \* Retry the original list or submit a different one.
First == /\ phase = "first" /\ phase' = "retry"              \* Install the original modules.
         /\ stored' = 1 /\ accepted' = TRUE                   \* The first request succeeds.
Retry == /\ phase = "retry" /\ phase' = "remove"             \* Repeat the same explicit ID.
         /\ stored' = IF Fault = implementation THEN incoming ELSE stored \* Replacing the occupant changes the visible list.
         /\ accepted' = (Fault # "reject")                     \* Even a different list is a successful no-op.
Remove == /\ phase = "remove" /\ phase' = "reuse"             \* Remove the occupied ID.
          /\ stored' = IF Fault = "keep" THEN stored ELSE 0     \* A stale listing must not survive removal.
          /\ accepted' = TRUE                                  \* Removal of a present ID succeeds.
Reuse == /\ phase = "reuse" /\ phase' = "done"               \* Register the second list into the free slot.
         /\ stored' = IF Fault = "stale" THEN 1 ELSE incoming   \* Read back only the newly supplied modules.
         /\ accepted' = TRUE                                   \* A removed name is available again.
Next == /\ UNCHANGED <<implementation, incoming>>               \* Use one store and one retry input.
        /\ (First \/ Retry \/ Remove \/ Reuse)                   \* Advance one call at a time.
\* Success cannot silently change the old list, and a removed name must become reusable.
INV_Reuse == phase # "first" =>                                 \* Check every returned operation.
    accepted /\ stored = CASE phase = "reuse" -> 0               \* The old registration is gone.
                        [] phase = "done" -> incoming            \* The new list is visible after reuse.
                        [] OTHER -> 1                           \* Before removal only the first list is visible.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
