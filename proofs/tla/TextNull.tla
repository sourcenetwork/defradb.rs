------------------------------- MODULE TextNull -------------------------------
\* Rust: crates/building-blocks/crdt/src/field/text.rs, encode, decode and
\* block_data. Trace a direct codec call separately from block publication.
CONSTANT Fault                                              \* One wrong wire or publication decision.
VARIABLES phase, value, explicit, wire, decoded, block        \* Value, operation and two observations.
vars == <<phase, value, explicit, wire, decoded, block>>       \* Entire state.
Init == /\ phase = "encode" /\ value \in {"nil", "empty", "text"} \* Empty is still text.
        /\ explicit \in BOOLEAN                              \* Ordinary write or explicit set.
        /\ wire = "new" /\ decoded = "new" /\ block = "new"  \* No answer yet.
Encode == /\ phase = "encode" /\ phase' = "read"             \* Choose the first-block format.
          /\ wire' = CASE value = "nil" -> IF Fault = "nil" THEN "empty" ELSE "f6" \* Use CBOR null.
                          [] value = "empty" /\ Fault = "empty" -> "f6" \* Wrongly collapse empty text.
                          [] OTHER -> value                  \* Edits encode a string.
          /\ UNCHANGED <<value, explicit, decoded, block>>    \* Leave the input untouched.
Read == /\ phase = "read" /\ phase' = "done"                \* Read back and check publication.
        /\ decoded' = IF wire = "f6" THEN "nil" ELSE wire     \* Only the marker decodes as null.
        /\ block' = IF value = "nil" /\ ~explicit /\ Fault # "omit" THEN "absent" ELSE wire \* Omit only an implicit null.
        /\ UNCHANGED <<value, explicit, wire>>                \* Retain encoding evidence.
Next == Encode \/ Read                                       \* Two decision stages.
\* Every value round-trips and the only missing block is an implicit initial null.
INV_Text == phase = "done" => /\ decoded = value             \* Exact value identity.
                              /\ (wire = "f6") = (value = "nil") \* Dedicated marker.
                              /\ block = (IF value = "nil" /\ ~explicit THEN "absent" ELSE wire) \* Publication policy.
Spec == Init /\ [][Next]_vars                                \* Allow completed states to stutter.
=============================================================================
