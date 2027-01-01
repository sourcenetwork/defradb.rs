------------------------------ MODULE BrowserFragmentNames ------------------------------
\* A browser checks fragment names before walking their references.
\* Two bodies with one name must never reach the walk, where a body could replace its sibling.
\* Rust: crates/engine/query/src/query_parse/fragment_depth.rs check and check_selected.
EXTENDS Sequences, FiniteSets
\* RED skips the duplicate-name check.
CONSTANT CheckNames
\* The request's names remain fixed while the checker decides whether to walk.
VARIABLES names, phase
\* The set drops repeated names, so the sizes agree exactly when no name repeats.
Unique == Cardinality({names[i] : i \in DOMAIN names}) = Len(names)
\* A request can have two independent definitions or two bodies sharing a name.
Init == /\ names \in {<<"A", "B">>, <<"A", "A">>}
        /\ phase = "names"
\* The walk runs only after the names are known to identify distinct bodies.
Check == /\ phase = "names"
         /\ phase' = IF ~CheckNames \/ Unique THEN "walk" ELSE "rejected"
         /\ UNCHANGED names
\* The checker may pause without changing the request.
Spec == Init /\ [][Check]_<<names, phase>>
\* Only unambiguous requests reach the walk.
INV_UniqueBeforeWalk == phase = "walk" => Unique
\* This guard cannot reject distinct names.
INV_NoFalseRefusal == phase = "rejected" => ~Unique
=============================================================================
