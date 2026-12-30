--------------------------- MODULE ViewBounds ---------------------------
\* A reader can scan from a lower bound or up to an upper bound in one view.
\* An open end must never let a key from another namespace through. A narrower
\* prefix supplied by the reader must keep restricting the scan.
\* Rust: crates/engine/datastore/src/multistore.rs prefix_iter_options
EXTENDS Naturals                                                 \* Encode namespace and logical key in separate digits.
CONSTANT Fault                                                  \* Remove one of the filters.
VARIABLES phase, side, narrow, got                               \* One projected set of matching physical keys.
vars == <<phase,side,narrow,got>>                               \* A reader chooses a side and an optional prefix.
Keys == {11,21,22,23,31}                                       \* Three rows in this view and one in each neighbor.
Init == /\ phase = "scan" /\ side \in {"start","end"}           \* Either endpoint may be open.
        /\ narrow \in BOOLEAN /\ got = {}                        \* The narrower prefix names only row 22.
InView(k) == IF narrow /\ Fault # "widen" THEN k = 22 ELSE k \in {21,22,23} \* A caller-supplied prefix takes precedence.
Allowed(k) == IF side = "start" THEN k >= 22 ELSE k < 23        \* Include the lower endpoint but exclude the upper one.
Next == /\ phase = "scan" /\ phase' = "done"                   \* Both iteration directions use the same filters.
        /\ got' = {k \in Keys : Allowed(k) /\ (InView(k) \/ Fault = side)} \* Retain namespace filtering at the open end.
        /\ UNCHANGED <<side,narrow>>                             \* The request does not change while reading.
\* No neighbor or row outside a narrower prefix may be returned, and both endpoints keep their meaning.
INV_Bounds == phase = "done" =>                                 \* Compare against the requested logical range.
    got = (IF narrow THEN {22} ELSE IF side = "start" THEN {22,23} ELSE {21,22}) \* A scan must also retain every wanted row.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
