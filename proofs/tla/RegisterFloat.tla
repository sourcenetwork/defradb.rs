--------------------------- MODULE RegisterFloat ---------------------------
\* A peer or a local writer supplies a register value.
\* A finite number may round to a finite endpoint but must never create an infinite vote.
\* The model isolates the narrowing check from other wire validation.
\* Rust: crates/building-blocks/crdt/src/field/lww/projection.rs
\* `project`, `array`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, shape, width, value, result                          \* Track one request and the observable outcome.
vars == <<phase, shape, width, value, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ shape \in {"scalar", "list", "nullable"}             \* Each list has a later sample to project.
        /\ width \in {32, 64}                                    \* Only Float32 can overflow here.
        /\ value \in {"fits", "rounds", "overflow", "infinite"}  \* Classify the last non-null sample by rounding.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<shape, width, value>>                                \* The same request supplies the answer.
        /\ result' = CASE Fault = "wide" /\ width = 64 /\ value = "overflow" -> "error"  \* Refuse valid wide data.
                     [] Fault = "endpoint" /\ width = 32 /\ value = "rounds" -> "error" \* Reject before rounding.
                     [] Fault = "existing" /\ value = "infinite" -> "error" \* Change existing wire semantics.
                     [] OTHER -> IF width = 32 /\ value = "overflow" THEN  \* Only a new infinity needs refusal.
                           CASE Fault = "scalar" /\ shape = "scalar" -> "vote" \* Wrongly accept a scalar.
                             [] Fault = "array" /\ shape = "list" -> "vote" \* Wrongly accept a list.
                             [] Fault = "nullable" /\ shape = "nullable" -> "null" \* Silently change a value.
                             [] OTHER -> "error"                   \* No register bytes are produced.
                         ELSE "vote"                               \* Keep values accepted by the prior projection.
\* The local writer and a peer must both refuse any new infinity before storing a vote.
INV_Vote == phase = "done" =>                         \* Only a finished request has a result.
    result = (IF value = "overflow" /\ width # 64 THEN "error" ELSE "vote") \* Do not manufacture infinity.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
