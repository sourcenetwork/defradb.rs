------------------------------ MODULE FloatAlias -------------------------------
\* Rust: FieldKind string decoding. Vary alias, list shape and nullability.
EXTENDS Naturals                                           \* Persisted field tags.
CONSTANT Fault                                             \* One alternate decode.
VARIABLES name, list, required, tag, phase                   \* Inputs and observed tag.
vars == <<name, list, required, tag, phase>>                 \* Complete state.
Init == /\ name \in {"Float", "Float64", "FloatReading"}  \* A longer name must not match.
        /\ list \in BOOLEAN /\ required \in BOOLEAN         \* Both scalar and list forms.
        /\ tag = "unread" /\ phase = "read"                \* Metadata is still textual.
Code == IF list THEN (IF required THEN 7 ELSE 20) ELSE (IF required THEN 24 ELSE 6) \* Float64 tags.
Expected == IF name = "FloatReading" THEN 0 ELSE Code \* Zero denotes a relation, not a Float64 tag.
Decode == CASE name = "Float" /\ required /\ ~list ->       \* The formerly missed arm.
                 (CASE Fault = "miss" -> 0          \* Fall through to a named reference.
                   [] Fault = "nullable" -> 6              \* Forget non-nullability.
                   [] Fault = "narrow" -> 25               \* Confuse Float32 and Float64.
                   [] OTHER -> 24)                          \* Required Float64.
            [] Fault = "prefix" /\ name = "FloatReading" -> Code                    \* Accidentally absorb other names.
            [] OTHER -> Expected                           \* All unchanged forms.
Next == /\ phase = "read" /\ tag' = Decode                 \* Decode exactly once.
        /\ phase' = "done" /\ UNCHANGED <<name, list, required>> \* Stable input.
INV_Alias == phase = "done" => tag = Expected               \* Check both category and tag.
Spec == Init /\ [][Next]_vars                              \* Allow stuttering.
=============================================================================
