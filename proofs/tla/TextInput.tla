------------------------------ MODULE TextInput -------------------------------
\* Rust: crates/building-blocks/crdt/src/field/text.rs, TextField::op, named_op,
\* apply, block_data and diff. A caller may construct a raw set directly.
\* A bad value must fail at each entry point, never appear as a local value or clear.
CONSTANT Fault                                            \* One missed operation boundary.
VARIABLES input, operation, outcome, phase                  \* Caller value, operation and result.
vars == <<input, operation, outcome, phase>>                \* Complete state.
Bad == {"int", "bool"}                                    \* Not a string or a null.
Init == /\ input \in Bad \cup {"text", "empty", "clear"}   \* Keep clear distinct from empty.
        /\ operation \in {"op", "named", "apply", "block", "diff"} \* Independent public entry points.
        /\ outcome = "new" /\ phase = "check"               \* Caller can bypass constructors.
Expected == IF input \in Bad THEN "refused" ELSE input       \* No conversion of invalid values.
Run == CASE Fault = "accept" /\ operation \in {"op", "named"} -> input \* Accept the wrong payload.
         [] Fault = "apply" /\ operation = "apply" -> input \* Apply an integer locally.
         [] Fault = "edits" /\ operation \in {"block", "diff"} /\ input \in Bad -> "empty" \* Erase instead of refusing.
         [] Fault = "clear" /\ input = "clear" -> "empty"  \* Lose explicit null.
         [] OTHER -> Expected                             \* Normal checked operation.
Next == /\ phase = "check" /\ outcome' = Run               \* Attempt exactly one operation.
        /\ phase' = "done" /\ UNCHANGED <<input, operation>> \* Keep the submitted value.
\* Each entry point refuses bad input and keeps strings and explicit clears distinct.
INV_Text == phase = "done" => outcome = Expected           \* Compare to the checked payload.
Spec == Init /\ [][Next]_vars                             \* Stuttering is harmless.
=============================================================================
