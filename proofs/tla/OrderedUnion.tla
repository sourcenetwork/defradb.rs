------------------------- MODULE OrderedUnion -------------------------
\* Rust: crates/engine/query/src/planner/builder/mod.rs
\* `plan_with_index_info`
\* Rust: crates/engine/query/src/planner/builder/index_methods.rs
\* `is_merged`, `try_select_index`
\* Two ages appear in either branch order. A third match can overlap the
\* first one. A scan that concatenates branches cannot stop at the end of
\* the first group: an unseen branch can contain the top result.
EXTENDS Naturals, Sequences                     \* Compare ages and collect them in a list.
CONSTANT Mode                                   \* one bad choice per red run
VARIABLES desc, high, overlap, page, phase, rows, prefix \* Inputs, step, output and trusted order.
vars == <<desc,high,overlap,page,phase,rows,prefix>>    \* All state tracked from plan to result.
Init == /\ desc \in BOOLEAN /\ high \in BOOLEAN   \* direction and branch order
        /\ overlap \in BOOLEAN /\ page \in {0,1,2} \* full, first, second
        /\ phase = "plan" /\ rows = <<>> /\ prefix = 0 \* No rows or ordering promises yet.
Branch == IF high THEN <<55,19>> ELSE <<19,55>> \* concatenation, not a merge sort
Plan == /\ phase = "plan" /\ phase' = "order"     \* Pick the ordering strategy for this union.
        /\ prefix' = IF Mode="Trust" THEN 1 ELSE 0 \* no shared ordered prefix
        /\ rows' = IF Mode="Early" /\ page=1 THEN <<Branch[1]>> \* A pushed-down limit loses the second branch.
                   ELSE Branch                                  \* Normally inspect both distinct matches.
        /\ UNCHANGED <<desc,high,overlap,page>>   \* Keep the caller's inputs fixed.
Ordered == IF Len(rows)=1 THEN rows               \* Sorting cannot recover an unseen match.
           ELSE IF (rows[1] > rows[2]) = (desc \/ Mode="Reverse") THEN rows \* Already in order?
           ELSE <<rows[2],rows[1]>>               \* Exchange ages only when out of order.
Sort == /\ phase="order" /\ phase'="slice"        \* Order the matches before taking a page.
        /\ rows' = IF prefix>0 THEN rows          \* A false prefix promise bypasses the sort.
                   ELSE IF overlap /\ Mode="Repeat" THEN <<Ordered[1],Ordered[1],Ordered[2]>> \* Count a shared match twice.
                   ELSE Ordered                   \* Order the distinct matches.
        /\ UNCHANGED <<desc,high,overlap,page,prefix>> \* Keep the request and plan.
Slice == /\ phase="slice" /\ phase'="done"         \* Return the requested window.
         /\ rows' = IF page=0 THEN rows ELSE <<rows[IF Mode="Skip" THEN 1 ELSE page]>> \* one offset
         /\ UNCHANGED <<desc,high,overlap,page,prefix>> \* Only the result and step change.
Next == Plan \/ Sort \/ Slice                       \* Run the three steps in order.
Expected == IF desc THEN <<55,19>> ELSE <<19,55>> \* answer independent of branches
\* Every finished union has the same answer as sorting all distinct matches first.
INV_Order == phase="done" => /\ prefix=0            \* No branch can supply a global order.
                              /\ rows=(IF page=0 THEN Expected ELSE <<Expected[page]>>) \* All or one row.
Spec == Init /\ [][Next]_vars                       \* Allow a finished result to stay put.
================================================================================
