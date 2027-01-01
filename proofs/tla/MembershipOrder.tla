------------------------- MODULE MembershipOrder -------------------------
\* Rust: crates/engine/query/src/planner/index_selection/conditions.rs
\* `can_be_ordered_by_filtered_index`, `filtered_index_order_prefix`
\* Rust: crates/engine/query/src/planner/index_selection/filter_to_scan.rs
\* `filter_to_index_scan`
\* A caller orders two matching prefixes. A page must never be cut before its suffixes are sorted.
\* Transactions and offsets must not change that order. Unordered requests keep their operand order.
\* Codes encode (a,b) as 10*a+b. The ASC index has two matches per lookup.
EXTENDS Naturals, Sequences                                       \* one-row pages
CONSTANT Mode                                                     \* single ordering fault
VARIABLES phase, order, swap, txn, prefix, scan, rows, page        \* query and result
vars == <<phase,order,swap,txn,prefix,scan,rows,page>>              \* all state
Init == /\ phase="plan" /\ order \in {"none","ASC","DESC"}         \* order both columns or neither
        /\ swap \in BOOLEAN /\ txn \in BOOLEAN                    \* both operand orders and readers
        /\ prefix=0 /\ scan = <<>> /\ rows = <<>> /\ page = <<>>   \* no data before planning
Reverse == order="DESC"                                         \* lookups run in descending order
SecondFirst == Reverse \/ (order="none" /\ swap)                    \* stable unordered operands
Forward == <<11,12,21,22>>                                        \* physical order
Swapped == <<21,22,11,12>>                                        \* scan in reverse operand order
Expected == IF Reverse THEN <<22,21,12,11>> ELSE IF SecondFirst THEN Swapped ELSE Forward \* oracle
Plan == /\ phase="plan" /\ phase'="scan"                            \* credit only proven ordering
        /\ prefix'=(IF order="none" THEN 0 ELSE IF ~Reverse \/ Mode="Full" THEN 2 ELSE 1) \* forward-only suffix
        /\ UNCHANGED <<order,swap,txn,scan,rows,page>>              \* same request
Scan == /\ phase="scan" /\ phase'="sort"                            \* scan each distinct operand
        /\ LET first == IF Mode="Written" THEN swap ELSE SecondFirst \* ordered operands override input
               raw == IF first THEN Swapped ELSE Forward           \* forward within each bucket
           IN scan'=(IF Mode="Early" /\ Reverse THEN SubSeq(raw,1,1) ELSE raw) \* don't limit partial order
        /\ UNCHANGED <<order,swap,txn,prefix,rows,page>>            \* defer the page
Sort == /\ phase="sort" /\ phase'="done"                            \* finish every equal prefix
        /\ rows'=(IF prefix=1 /\ Len(scan)=4 /\ ~(txn /\ Mode="Txn") THEN \* both readers require the sort
                    <<scan[2],scan[1],scan[4],scan[3]>>             \* sort each suffix descending
                  ELSE IF Mode="Unordered" /\ order="none" THEN Forward ELSE scan) \* no hidden order
        /\ page'=(IF Mode="Offset" THEN <<rows'[1]>> ELSE IF Len(rows')<2 THEN <<>> ELSE <<rows'[2]>>) \* offset past end
        /\ UNCHANGED <<order,swap,txn,prefix,scan>>                 \* no further changes
Next == Plan \/ Scan \/ Sort                                        \* stop at the first page boundary
\* Only the prefix is known in reverse, and the second row must match the complete sort.
INV_Order == /\ (phase#"plan" /\ Reverse => prefix=1)               \* no reverse suffix claim
             /\ (phase="done" => (rows=Expected /\ page = <<Expected[2]>>)) \* order before pagination
Spec == Init /\ [][Next]_vars \* The final page cannot move the scan backwards.
================================================================================
