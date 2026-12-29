------------------------- MODULE GroupRelationPage -------------------------
\* Rust: crates/engine/query/src/plan/type_join/type_join_many/children.rs scan_children_of, build_grouped_array
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits
EXTENDS Naturals, Sequences
CONSTANT Mode
VARIABLES author, offset, ordered, step, rows, page
vars == <<author, offset, ordered, step, rows, page>>
Books == <<[owner |-> 1, rating |-> 4], [owner |-> 2, rating |-> 4],
           [owner |-> 1, rating |-> 4], [owner |-> 1, rating |-> 5],
           [owner |-> 2, rating |-> 4], [owner |-> 1, rating |-> 5]>>
Own(p) == SelectSeq(Books, LAMBDA b: b.owner = p)
Members(s, score) == {i \in 1..Len(s) : s[i].rating = score}
Init == /\ author \in 1..2 /\ offset \in 0..1 /\ ordered \in BOOLEAN
        /\ step = "read" /\ rows = <<>> /\ page = {}
Stop == IF ordered THEN Mode = "Ordered" ELSE Mode = "Unordered"
Scan == /\ step = "read" /\ step' = "group"
        /\ rows' = IF Stop THEN SubSeq(Own(author),1,offset+1)
                   ELSE IF Mode = "Mix" THEN Books ELSE Own(author)
        /\ UNCHANGED <<author,offset,ordered,page>>
Group == /\ step = "group" /\ step' = "done"
         /\ page' = Members(rows, IF Mode = "Offset" THEN 4 ELSE 4+offset)
         /\ UNCHANGED <<author,offset,ordered,rows>>
Next == Scan \/ Group
INV_Members == step = "done" => page = Members(Own(author),4+offset)
Spec == Init /\ [][Next]_vars
================================================================================
