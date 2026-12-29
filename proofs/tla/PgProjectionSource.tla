--------------------- MODULE PgProjectionSource ---------------------
EXTENDS Naturals, Sequences
\* Rust: crates/database/pg-compat/src/bridge/expr.rs translate_projection, projection_fields, translate_order
\* Rust: crates/database/pg-compat/src/encode.rs projection_schema, encode_projection
\* The two stored columns have different types and values. A label can
\* name either source or a third, nonexistent field. Repetition is legal.
CONSTANT Mode
VARIABLES src, label, phase, header, row, qualified, orderKey
vars == <<src, label, phase, header, row, qualified, orderKey>>
TypeOf == <<"text", "int", "unknown">>
ValueOf == <<"Oslo", "47", "missing">>
Init == /\ src \in [1..2 -> 1..2]                  \* Two SQL positions.
        /\ label \in [1..2 -> 1..3]                \* Names are independent.
        /\ qualified \in BOOLEAN /\ orderKey = 0
        /\ phase = "bound" /\ header = <<>> /\ row = <<>>
\* ORDER BY names the second stored field. A qualified reference bypasses
\* aliases; two outputs with that name conflict only for distinct sources.
Matches == {i \in 1..2 : label[i] = 2}
Sources == {src[i] : i \in Matches}
Ambiguous == 3  \* Neither source position is a valid answer.
Expected == IF qualified \/ Sources = {} THEN 2
            ELSE IF Sources = {1,2} THEN Ambiguous ELSE CHOOSE s \in Sources : TRUE
Lookup == CASE (qualified /\ Mode # "Qualified") \/ Matches = {} -> 2
             [] Mode = "IgnoreAlias" -> 2
             [] OTHER -> IF Matches = {1,2} /\ Mode # "Ambiguous"
                            /\ (src[1] # src[2] \/ Mode = "Repeated")
                         THEN Ambiguous ELSE IF 1 \in Matches THEN src[1] ELSE src[2]
Describe == /\ phase = "bound" /\ phase' = "described"
            /\ orderKey' = Lookup
            /\ header' = [i \in 1..2 |-> <<IF Mode = "Header" THEN src[i] ELSE label[i],
                                           TypeOf[IF Mode = "Oid" THEN label[i] ELSE src[i]]>>]
            /\ UNCHANGED <<src, label, row, qualified>>
Execute == /\ phase = "described" /\ phase' = "done"
           /\ row' = [i \in 1..(IF Mode = "Collapse" /\ src[1] = src[2] THEN 1 ELSE 2) |->
                         ValueOf[IF Mode = "Label" THEN label[i] ELSE src[i]]]
           /\ UNCHANGED <<src, label, header, qualified, orderKey>>
INV_Source == /\ phase # "bound" => orderKey = Expected
              /\ phase # "bound" => header = [i \in 1..2 |-> <<label[i], TypeOf[src[i]]>>]
              /\ phase = "done" => row = [i \in 1..2 |-> ValueOf[src[i]]]
Spec == Init /\ [][Describe \/ Execute]_vars
=====================================================================
