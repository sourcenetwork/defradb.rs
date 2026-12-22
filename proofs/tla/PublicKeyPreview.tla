------------------------- MODULE PublicKeyPreview -------------------------
\* The verifier shows the caller a preview of a rejected key. Place one
\* character of each UTF-8 width near byte 64 with ASCII on either side.
\* It must show the longest whole prefix that fits and report the original
\* length exactly when that prefix is shorter than the input.
\* Rust: crates/foundation/crypto/src/keys/generation.rs public_key_from_string
EXTENDS Naturals                                    \* Count bytes from zero.
CONSTANT Mode                                       \* Green or one broken rule.
VARIABLES start, width, tail, cut                    \* Text shape and candidate offset.
vars == <<start, width, tail, cut>>                  \* State for stuttering steps.
End == start + width + tail                         \* Original byte count.
Limit == IF End <= 64 THEN End ELSE 64              \* Available byte budget.
Marks == (0..start) \cup ((start + width)..End)     \* Legal places to cut.
Init == /\ start \in 60..65                        \* First byte of the character.
        /\ width \in 1..4                          \* Number of bytes it occupies.
        /\ tail \in 0..4                           \* Remaining ASCII bytes.
        /\ cut = End + 1                            \* No candidate has been chosen yet.
Done == cut <= End /\ (cut \in Marks \/ Mode = "Split")  \* Split accepts the first candidate.
Next == /\ ~Done                                    \* Choose a candidate or back up.
        /\ cut' = IF cut > End THEN Limit            \* Try the full budget first.
                  ELSE IF Mode = "Short" /\ cut = start + 1  \* Short skips the first mark.
                       THEN cut - 2 ELSE cut - 1     \* Otherwise retreat one byte.
        /\ UNCHANGED <<start, width, tail>>         \* The source never changes.
Truncated == End > 64 \/ Mode = "Gate"               \* Gate also labels short text.
Reported == IF Mode = "Length" THEN cut ELSE End    \* Length counts only shown bytes.
\* The preview ends between characters within the byte budget.
INV_Whole == Done => cut \in Marks /\ cut <= Limit
\* No longer whole prefix fits the budget.
INV_Longest == Done => \A p \in Marks : p <= Limit => p <= cut
\* Exactly shortened previews carry the original byte count.
INV_Suffix == Done => (Truncated = (cut < End)) /\ (Truncated => Reported = End)
Spec == Init /\ [][Next]_vars                       \* Search until the preview is ready.
=============================================================================
