------------------------------ MODULE FieldCode ------------------------------
\* Rust: crates/foundation/schema/src/field_kind.rs, FieldKind::deserialize.
\* A JSON reader either emits the same code or refuses it. An unknown number
\* must never become a different valid field just because its low byte fits.
EXTENDS Naturals                                          \* Nonnegative input tags.
CONSTANT Fault                                            \* One broken decoding rule.
VARIABLES input, output, phase                            \* Keep the original and the result.
vars == <<input, output, phase>>                          \* All state.
Init == /\ input \in (0..32) \cup {99, 255, 256, 258}      \* All assigned tags and representative errors.
        /\ output = 0 /\ phase = "read"                   \* Before inspecting the tag.
Refusal == 999                                            \* A sentinel outside this finite input domain.
Assigned(n) == n \in (0..15) \cup (18..31)                 \* Two reserved slots separate the ranges.
Decode == CASE Fault = "wrap" /\ input > 255 -> input % 256 \* Lose high bits before checking.
            [] Fault = "gap" /\ input \in {16,17} -> input \* Mistake a reserved slot for a kind.
            [] Fault = "zero" /\ input = 0 -> Refusal     \* Refuse the explicit None tag.
            [] Fault = "fallback" /\ ~Assigned(input) -> 0 \* Re-emit an unknown tag as None.
            [] OTHER -> IF Assigned(input) THEN input ELSE Refusal \* Preserve valid codes.
Next == /\ phase = "read" /\ output' = Decode              \* Accept or refuse once.
        /\ phase' = "done" /\ UNCHANGED input              \* Keep the original for comparison.
\* Successful reads retain identity and every other tag is refused.
INV_Tag == phase = "done" => output = (IF Assigned(input) THEN input ELSE Refusal) \* No aliasing.
Spec == Init /\ [][Next]_vars                             \* Allow stuttering.
=============================================================================
