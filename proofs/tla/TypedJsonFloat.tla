--------------------------- MODULE TypedJsonFloat ---------------------------
\* A caller requests a JSON number or list at a declared precision.
\* An overflowing number must reject the whole conversion, not turn into null.
\* The caller can still choose its own fallback after rejection.
\* Rust: crates/building-blocks/document/src/encoding.rs
\* `json_to_normal_value_for_kind`, `json_to_normal_value_for_array_kind`, `json_float32`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, shape, width, value, result                          \* Track one request and the observable outcome.
vars == <<phase, shape, width, value, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ shape \in {"scalar", "required", "nullable"}          \* Nullable lists begin with a real null.
        /\ width \in {32, 64}                                    \* Honor the requested target width.
        /\ value \in {"finite", "endpoint", "overflow"}          \* Model the final number after rounding to Float32.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<shape, width, value>>                                \* The same request supplies the answer.
        /\ result' = IF value = "overflow" /\ (width = 32 \/ Fault = "wide") THEN \* Only the narrow type loses this number.
                        CASE Fault = "scalar" /\ shape = "scalar" -> "infinite" \* A bad cast appears to succeed.
                          [] Fault = "array" /\ shape = "required" -> "prefix" \* Drop the invalid suffix.
                          [] Fault = "null" /\ shape = "nullable" -> "twoNulls" \* Incorrectly substitute null.
                          [] OTHER -> "none"                       \* Let the caller handle the rejected field.
                      ELSE IF Fault = "boundary" /\ value = "endpoint" /\ width = 32 THEN "none" \* Check too early.
                      ELSE IF Fault = "compact" /\ shape = "nullable" THEN "required" \* Incorrectly discard nulls.
                      ELSE shape                                  \* Return the complete typed value.
\* A failed conversion cannot present a prefix, null substitute or infinity as a typed field.
INV_Field == phase = "done" =>                         \* Only a finished request has a result.
    result = (IF width = 32 /\ value = "overflow" THEN "none" ELSE shape) \* Success keeps the complete shape.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
