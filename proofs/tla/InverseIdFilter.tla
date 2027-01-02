------------------------- MODULE InverseIdFilter -------------------------
\* Rust: crates/engine/query/src/planner/builder/filter_prep.rs prepare_filter
\* A book is linked to Alice, another publisher, or nobody. A lookup asks
\* for Alice, sometimes with an extra test on the publisher's name.
EXTENDS Naturals                                                 \* 0 is absent, 1 is Alice, 2 is another publisher
CONSTANT Mode                                                    \* choose a single faulty rewrite
VARIABLES phase, owner, slot, projected, extra, linked, pushed, keep \* request and row outcome
vars == <<phase,owner,slot,projected,extra,linked,pushed,keep>>     \* all state
Init == /\ phase="scan" /\ owner \in BOOLEAN /\ slot \in BOOLEAN  \* a described slot need not be stored
        /\ projected \in BOOLEAN /\ linked \in 0..2               \* visible or unselected counterpart
        /\ extra \in {"none","Alice","Other"}                    \* singleton or conjunctive predicate
        /\ pushed=FALSE /\ keep=TRUE                             \* input row
Local == owner /\ slot /\ extra="none"                           \* stored ID can answer the standalone test
Scan == /\ phase="scan" /\ phase'="join"                          \* resolve scan-local conditions first
        /\ pushed'=((Local /\ Mode#"Never")                      \* preserve primary pushdown
             \/ (Mode="Slot" /\ slot /\ extra="none")             \* synthetic ID appears local
             \/ (Mode="Missing" /\ owner /\ ~slot)                \* absent field cannot be read
             \/ (Mode="Compound" /\ owner /\ slot))               \* do not replace compound predicates
        /\ keep'=(~pushed' \/ (owner /\ slot /\ linked=1))         \* inverse slots are empty here
        /\ UNCHANGED <<owner,slot,projected,extra,linked>>          \* same request
Join == /\ phase="join" /\ phase'="done"                          \* compare the related document
        /\ keep'=(keep /\ (projected \/ Mode#"Hidden")            \* hidden relations must participate
             /\ (linked=1 \/ (Mode="Orphan" /\ linked=0))         \* require a matching publisher
             /\ (extra#"Other" \/ Mode="Name"))                   \* evaluate the sibling name
        /\ UNCHANGED <<owner,slot,projected,extra,linked,pushed>>   \* immutable plan
Next == Scan \/ Join                                              \* no step after rendering
\* Only local IDs are pushed down, and hiding a relation never changes the matching books.
INV_Match == /\ (phase#"scan" => pushed=Local)                    \* only a stored key can be pushed
             /\ (phase="done" => keep=(linked=1 /\ extra#"Other")) \* exact result irrespective of projection
Spec == Init /\ [][Next]_vars \* The joined result is the final state.
================================================================================
