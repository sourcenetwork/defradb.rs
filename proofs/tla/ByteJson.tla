------------------------------- MODULE ByteJson -------------------------------
\* crates/building-blocks/document/src/encoding.rs normal_value_to_json and bytes_to_json.
\* Rust: document/src/encoding.rs. Distinguish absence, empty bytes, an empty
\* list and ordered mixed elements. Scalar encoding is a known observation.
CONSTANT Fault                                            \* Wrong representation choice.
VARIABLES value, token, phase                             \* Input shape and output JSON token.
vars == <<value, token, phase>>                            \* Complete state.
Init == /\ value \in {"bytes", "optional", "absent", "emptyBytes", "emptyList", "list", "optionalList", "mixed", "text"} \* Typed inputs.
        /\ phase = "render" /\ token = "pending"           \* No output yet.
Expected == CASE value \in {"bytes", "optional"} -> "00ab" \* One sequence is always a hex string.
              [] value = "absent" -> "null"               \* Missing field or list.
              [] value = "emptyBytes" -> "emptyString"    \* Present and empty.
              [] value = "emptyList" -> "[]"              \* No elements, not null.
              [] value = "mixed" -> "[00ab,null,emptyString]" \* Keep missing positions.
              [] value = "text" -> "00AB"                 \* Unchanged plain string.
              [] OTHER -> "[00ab,emptyString]"             \* List and optional list agree.
Render == CASE Fault = "numbers" /\ value = "optional" -> "[0,171]" \* Generic byte serialization.
            [] Fault = "collapse" /\ value = "emptyList" -> "null" \* Confuse empty and absent lists.
            [] Fault = "filter" /\ value = "mixed" -> "[00ab,emptyString]" \* Lose an element.
            [] Fault = "string" /\ value = "text" -> "00ab" \* Convert a literal.
            [] OTHER -> Expected                          \* Correct envelope.
Next == /\ phase = "render" /\ token' = Render              \* Render one input.
        /\ phase' = "done" /\ UNCHANGED value               \* Do not mutate the field.
\* Every raw sequence uses its scalar token and keeps the enclosing list shape.
INV_Bytes == phase = "done" => token = Expected             \* Compare token and shape.
Spec == Init /\ [][Next]_vars                             \* Permit stuttering.
=============================================================================
