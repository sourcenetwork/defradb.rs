---------------------------- MODULE PropertyNull -------------------------------
\* crates/building-blocks/document/src/document.rs Document::to_cbor.
\* Rust: Document::to_cbor skips absent properties and retains nested nulls.
CONSTANT Fault                                              \* One incorrect omission rule.
VARIABLES value, entries, phase                              \* Input, encoded entries and progress.
vars == <<value, entries, phase>>                            \* Complete state.
Absent == {"missing", "plainNull", "jsonNull", "inputNull"} \* Four representations of absence.
Init == /\ value \in Absent \cup {"objectNull", "arrayNull"} \* Object and array contain nulls.
        /\ entries = {} /\ phase = "encode"                 \* No properties emitted yet.
Expected == IF value \in Absent THEN {"name"} ELSE {"name", value} \* Other properties survive.
Write == CASE Fault = "wrapped" /\ value = "jsonNull" -> {"name", value} \* Keep a root-level null.
           [] Fault = "nested" /\ value \notin Absent -> {"name"} \* Discard a present container.
           [] Fault = "neighbor" -> {}                       \* Drop an unrelated property.
           [] OTHER -> Expected                              \* Filter only absent properties.
Next == /\ phase = "encode" /\ entries' = Write              \* One canonical write.
        /\ phase' = "done" /\ UNCHANGED value                \* Leave input untouched.
\* Only the four forms of property absence omit a field.
INV_Property == phase = "done" => entries = Expected         \* Canonical property set.
Spec == Init /\ [][Next]_vars                                \* Permit stuttering.
=============================================================================
