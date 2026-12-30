------------------------------ MODULE CTypeByte ------------------------------
\* A client adds a field with a numeric CRDT code. The field uses the same
\* decoder as a standalone code. Neither may wrap 257 into 1 or discard
\* an unknown byte before validation.
\* Rust: crates/foundation/schema/src/ctype.rs
\* `deserialize`, `from_u8`.
EXTENDS Naturals                                        \* The numeric branch first extracts an unsigned integer.
CONSTANT Fault                                          \* One wire error at a time.
VARIABLES code, byte, phase                              \* Input and result of the shared decoder.
vars == <<code, byte, phase>>                            \* All modeled state.
Refused == 512                                           \* Sentinel outside the byte domain.
Init == /\ code \in (0..257 \cup {511})                 \* Every byte and three wrapping inputs.
        /\ byte = Refused /\ phase = "decode"            \* No numeric dispatch yet.
Next == /\ phase = "decode"                             \* Decode before choosing a CRDT.
        /\ byte' = CASE Fault = "wrap" -> code % 256     \* Lose the high bits before checking the code.
                    [] Fault = "unknown" /\ code = 8 -> Refused \* Discard an unnamed byte.
                    [] Fault = "limit" /\ code = 255 -> Refused \* Reject the last valid byte.
                    [] OTHER -> IF code < 256 THEN code ELSE Refused \* Checked conversion.
        /\ phase' = "done" /\ UNCHANGED code             \* Preserve the input for comparison.
\* Every successful byte matches its input, and every wider input is refused.
INV_Byte == phase = "done" => IF code <= 255 THEN byte = code ELSE byte = Refused \* No aliasing.
Spec == Init /\ [][Next]_vars                            \* Stuttering cannot reinterpret a tag.
=============================================================================
