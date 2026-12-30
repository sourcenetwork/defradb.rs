------------------------------ MODULE CTypeByte ------------------------------
\* Rust: schema/src/ctype.rs deserialize and FieldDescription.Typ.
EXTENDS Naturals                                        \* The numeric branch first extracts an unsigned integer.
CONSTANT Fault                                          \* One wire error at a time.
VARIABLES code, nested, byte, phase                       \* Raw or field-level decode and result.
vars == <<code, nested, byte, phase>>                     \* All modeled state.
Refused == 512                                           \* Sentinel outside the byte domain.
Init == /\ code \in (0..257 \cup {511}) /\ nested \in BOOLEAN \* Every byte and three wrapping inputs.
        /\ byte = Refused /\ phase = "decode"            \* No numeric dispatch yet.
Next == /\ phase = "decode"                             \* Decode before choosing a CRDT.
        /\ byte' = CASE Fault = "wrap" /\ ~nested -> code % 256 \* Lose high bits on a raw number.
                    [] Fault = "field" /\ nested -> code % 256 \* Lose high bits in a field.
                    [] Fault = "unknown" /\ code = 8 -> Refused \* Discard an unnamed byte.
                    [] Fault = "limit" /\ code = 255 -> Refused \* Reject the last valid byte.
                    [] OTHER -> IF code < 256 THEN code ELSE Refused \* Checked conversion.
        /\ phase' = "done" /\ UNCHANGED <<code, nested>>  \* Preserve the input for comparison.
INV_Byte == phase = "done" => IF code <= 255 THEN byte = code ELSE byte = Refused \* No aliasing.
Spec == Init /\ [][Next]_vars                            \* Stuttering cannot reinterpret a tag.
=============================================================================
