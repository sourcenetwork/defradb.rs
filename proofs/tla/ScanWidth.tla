--------------------------- MODULE ScanWidth ---------------------------
\* A storage reader can ask for a prefix and either or both endpoints.
\* It must never read past the declared fields, ignore an upper or lower bound,
\* reject a full exact match, or count two bounds on one field twice.
\* Rust: crates/engine/storage/src/index/range_iterator.rs RangeIterator::new_prefix_with, RangeIterator::new_range, check_width
EXTENDS Naturals                                                 \* Compare counts including zero.
CONSTANT Fault                                                   \* Break one admission rule at a time.
VARIABLES phase, fields, prefix, lower, upper, open               \* An owner's index shape and a caller's request.
vars == <<phase, fields, prefix, lower, upper, open>>             \* Only the decision changes.
Init == /\ phase = "ask" /\ fields \in 1..2 /\ prefix \in 0..3   \* Include exact, partial and oversized prefixes.
        /\ lower \in BOOLEAN /\ upper \in BOOLEAN /\ open = FALSE \* Each endpoint may be unbounded.
Extra == IF Fault = "double" /\ lower /\ upper THEN 2           \* A broken reader counts two range fields.
         ELSE IF (lower /\ Fault # "lower") \/ (upper /\ Fault # "upper") THEN 1 \* One or both use a field.
         ELSE IF Fault = "exact" THEN 1 ELSE 0                  \* An exact match needs no spare field.
Next == /\ phase = "ask" /\ phase' = "done"                     \* Check before opening any iterator.
        /\ open' = (prefix + Extra <= fields \/ Fault = "wide")  \* Reject any unavailable field.
        /\ UNCHANGED <<fields, prefix, lower, upper>>             \* Never trim the caller's request.
\* A bounded reader needs a free field; an unbounded reader may fill its prefix.
INV_Width == phase = "done" =>                                  \* Match a strict or non-strict index check.
    open = (IF lower \/ upper THEN prefix < fields ELSE prefix <= fields) \* This excludes an extra suffix over the document ID.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
