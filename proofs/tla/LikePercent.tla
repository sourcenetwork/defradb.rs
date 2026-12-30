---------------------------- MODULE LikePercent -------------------------------
\* Rust: crates/engine/storage/src/index/matcher/mod.rs, like_match and
\* NlikeMatcher::matches. A percent column can match the current row's
\* left prefix or extend the previous row's match by one byte.
CONSTANT Fault                                              \* One broken transition.
VARIABLES phase, left, above, diagonal, string, matched, negated \* One in-place cell and the public answers.
vars == <<phase, left, above, diagonal, string, matched, negated>> \* Complete state.
Init == /\ phase = "read" /\ left \in BOOLEAN /\ above \in BOOLEAN \* Both possible sources.
        /\ diagonal \in BOOLEAN /\ string \in BOOLEAN       \* A stale literal cell and input type.
        /\ matched = FALSE /\ negated = FALSE                \* Answers not computed yet.
Cell == CASE Fault = "diagonal" -> diagonal \/ above          \* Old recurrence loses the empty match.
          [] Fault = "extend" -> left                         \* Only zero bytes can be consumed.
          [] OTHER -> left \/ above                           \* Current left or previous above.
Next == /\ phase = "read" /\ phase' = "done"                \* Apply the wildcard.
        /\ matched' = (string /\ Cell)                        \* LIKE requires a string.
        /\ negated' = ((string \/ Fault = "nonstring") /\ ~matched') \* NLIKE excludes non-strings too.
        /\ UNCHANGED <<left, above, diagonal, string>>        \* Keep the source cells visible.
\* For strings the two answers are complementary and precisely the legal paths match; other inputs match neither.
INV_Like == phase = "done" => /\ matched = (string /\ (left \/ above)) \* All and only legal paths.
                              /\ negated = (string /\ ~matched) \* No negated match for nulls.
Spec == Init /\ [][Next]_vars                                 \* One transition per cell.
=============================================================================
