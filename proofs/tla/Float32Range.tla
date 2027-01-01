---- MODULE Float32Range ----
\* The planner picks a rounded key, then reads in ascending or descending order.
\* Reading near the cut must return exactly the rows the scan would keep.
\* Rust: crates/engine/query/src/planner/index_selection/values.rs range_bound
\* Rust: crates/engine/query/src/planner/index_selection/filter_to_scan.rs filter_to_index_scan
\* Rust: crates/engine/query/src/planner/index_selection/path_bounds.rs composite_range
\* Work on integer ranks so the cut can sit between two stored values.
EXTENDS Naturals
\* Break one planning decision per red run.
CONSTANT Fault
\* The physical direction, comparison, threshold and accumulated answers.
VARIABLES desc, lower, closed, cut, seen, result
\* The middle key occurs twice. Both rows must survive or neither may survive.
Keys == <<0, 2, 2, 4>>
\* Choose row IDs instead of values to keep the duplicates distinct.
Rows == 1..4
\* The full scan uses the actual threshold, which always rounds to 2 here.
Pass(v) == (IF lower THEN v > cut ELSE v < cut) \/ (closed /\ v = cut)
\* A broken planner never adjusts strictness or always admits the rounded key.
Include == CASE Fault = "strict" -> closed [] Fault = "wide" -> TRUE [] OTHER -> Pass(2)
\* Reverse the byte order when the field is descending.
Byte(v) == IF desc THEN 4 - v ELSE v
\* A lower bound in values becomes an upper bound in descending bytes.
Low == IF desc /\ Fault # "swap" THEN ~lower ELSE lower
\* Test the index comparison and admit an equal key only when the filter does.
Read(v) == (IF Low THEN Byte(v) > Byte(2) ELSE Byte(v) < Byte(2)) \/ (v = 2 /\ Include)
\* Start a scan with either direction, either comparison and any nearby threshold.
Init == /\ desc \in BOOLEAN /\ lower \in BOOLEAN /\ closed \in BOOLEAN
        \* Try an exact cut as well as a cut on either side.
        /\ cut \in 1..3 /\ seen = {} /\ result = {}
\* Process an unseen row, or keep the final answer when finished.
Next ==
    \* The scan can visit the rows in any order.
    \/ \E id \in Rows \ seen :
        \* Mark the row visited.
        /\ seen' = seen \cup {id}
        \* Add it only if the planned bounds permit it.
        /\ result' = (IF Read(Keys[id]) THEN result \cup {id} ELSE result)
        \* The query stays fixed throughout the scan.
        /\ UNCHANGED <<desc, lower, closed, cut>>
    \* The complete scan keeps its answer.
    \/ /\ seen = Rows /\ UNCHANGED <<desc, lower, closed, cut, seen, result>>
\* Every visited row is returned exactly when the full scan would include it.
INV_Rows == result = {id \in seen : Pass(Keys[id])}
====
