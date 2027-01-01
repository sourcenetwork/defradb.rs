------------------------- MODULE JsonCursorBoundary -------------------------
\* Two ordered documents have a boolean, object or array as their key.
\* A scalar seek can repeat the first boolean or refuse a valid container.
\* The cursor must instead cross the boundary once, counting documents.
\* Rust: crates/engine/query/src/planner/builder/cursor.rs
\* `expand_cursor_plan`, `configure_scan_for_cursor`
\* Rust: crates/engine/query/src/plan/cursor.rs
\* `next_forward`, `populate_backward_buffer_slow`
EXTENDS Naturals, Sequences \* Use numbered IDs in an ordered result list.
CONSTANT Mode                                      \* one red decision per run
VARIABLES kind, backward, phase, ids, token, rows, more \* Track order, direction, page cursor, results and lookahead.
vars == <<kind,backward,phase,ids,token,rows,more>> \* These values describe the whole traversal.
Init == /\ kind \in {"boolean","object","array","integer"} \* scalar control
        /\ backward \in BOOLEAN /\ phase="first"   \* start from either end
        /\ ids = IF backward THEN <<2,1>> ELSE <<1,2>> \* unique document order
        /\ token=0 /\ rows = <<>> /\ more=FALSE \* Before the first read there is no cursor or result.
First == /\ phase="first" /\ phase'="resume" \* Emit one row and decide whether a second page exists.
         /\ token'=ids[1] /\ rows' = <<ids[1]>>      \* one result, regardless of leaf count
         /\ more'= ~(kind="array" /\ Mode="Bound")  \* probing one more key is not one more row
         /\ UNCHANGED <<kind,backward,ids>> \* The requested direction and document order stay fixed.
Resume == /\ phase="resume" /\ phase'="done" \* Read the page after the token in traversal order.
          /\ rows'=CASE kind="boolean" /\ Mode="Scalar" -> Append(rows,token) \* false repeats
                    [] kind="object" /\ Mode="Reject" -> rows \* invalid scalar conversion
                    [] kind="array" /\ Mode="Leaf" -> Append(rows,token) \* another leaf of the boundary
                    [] backward /\ Mode="Before" -> rows \* wrong end of the traversal
                    [] OTHER -> Append(rows,ids[2])       \* skip boundary, take next document
          /\ more'=(Mode="Probe") /\ UNCHANGED <<kind,backward,ids,token>> \* There is no third document; a positive probe would be false.
Next == First \/ Resume \* Read the two pages in sequence.
\* The first page must advertise its successor and the second must finish without duplicates.
INV_Resume == /\ (phase="resume" => more /\ token=ids[1]) \* second row is still outstanding
              /\ (phase="done" => rows=ids /\ ~more)      \* neither a gap nor a repeated row
Spec == Init /\ [][Next]_vars \* The completed page can remain at rest.
================================================================================
