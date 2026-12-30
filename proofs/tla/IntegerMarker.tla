---------------------------- MODULE IntegerMarker -----------------------------
\* Rust: crates/engine/storage/src/encoding/varint/decode.rs, signed and
\* unsigned ascending decoding and signed descending decoding. Give each
\* marker enough bytes so that a truncated input cannot mask a bad width.
EXTENDS Integers                                              \* Signed marker offsets.
CONSTANT Fault                                                \* One faulty lower bound.
VARIABLES marker, kind, outcome, phase                          \* Input and admission result.
vars == <<marker, kind, outcome, phase>>                       \* Complete state.
Init == /\ marker \in 0..137                                  \* All markers through small positive one.
        /\ kind \in {"unsigned", "signed", "descending"}    \* Signed directions share a reader.
        /\ outcome = "new" /\ phase = "read"                 \* No bytes consumed yet.
Offset == marker - 136                                        \* Distance from the zero marker.
Admit == IF kind = "unsigned" THEN Fault = "wrap" \/ Offset >= 0 \* Stop before the cast.
         ELSE Offset >= 0 \/ Fault = "wide" \/ (0 - Offset <= IF Fault = "short" THEN 7 ELSE 8) \* Check signed widths.
Next == /\ phase = "read" /\ UNCHANGED <<marker, kind>>       \* Read the first byte.
        /\ outcome' = IF Admit THEN "accepted" ELSE "error"   \* Refuse out-of-domain inputs.
        /\ phase' = "done"                                    \* Final result.
\* The two signed decoders admit markers from 128; ascending unsigned starts at 136.
INV_Marker == phase = "done" => ((outcome = "accepted") = (marker >= IF kind = "unsigned" THEN 136 ELSE 128)) \* Exact lower limits.
Spec == Init /\ [][Next]_vars                                  \* The reader can stop after one decision.
=============================================================================
