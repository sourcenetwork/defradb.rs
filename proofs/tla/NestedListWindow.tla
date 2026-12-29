------------------------- MODULE NestedListWindow -------------------------
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits, collect, apply
\* Rust: crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan
\* Two books have three chapters each. Each chapter list takes its own page
\* after the full counts are read. An outer page may hide the first book.
\* A list already paged by a group or a general join is not sliced twice.
EXTENDS Naturals, Sequences                           \* count and slice ordered children
CONSTANT Mode                                       \* one bad decision per red run
VARIABLES outer, owned, skip, cap, phase, counts, rows \* request, progress and result
vars == <<outer,owned,skip,cap,phase,counts,rows>>     \* all mutable state
Books == << <<1,2,3>>, <<4,5,6>> >>                  \* sorted child lists
Cut(xs) == SubSeq(xs,skip+1,IF cap=0 \/ skip+cap>Len(xs) THEN Len(xs) ELSE skip+cap) \* clip at the last match
Expected(xs) == IF skip>=Len(xs) THEN <<>> ELSE     \* an independent suffix and cap
    LET rest == SubSeq(xs,skip+1,Len(xs)) IN        \* first consume the offset
    IF cap=1 THEN <<Head(rest)>> ELSE rest           \* one row or all remaining rows
Page == <<Expected(Books[1]),Expected(Books[2])>>    \* expected independent answers
Init == /\ outer \in BOOLEAN /\ owned \in BOOLEAN    \* another owner can page first
        /\ skip \in {0,1,3} /\ cap \in {0,1,3}       \* unbounded, bounded and exhausted
        /\ phase="count" /\ counts = <<>>           \* no totals yet
        /\ rows=(IF owned THEN Page ELSE Books)     \* only deferred lists start unsliced
Count == /\ phase="count" /\ phase'="display"       \* reductions precede the display
         /\ counts' = IF Mode="Early" THEN <<Len(Page[1]),Len(Page[2])>> ELSE <<3,3>> \* full inputs
         /\ UNCHANGED <<outer,owned,skip,cap,rows>>  \* counting does not consume rows
Show == /\ phase="display" /\ phase'="done"          \* prepare this parent's response
        /\ LET take == ~owned \/ Mode="Twice"         \* only deferred lists
               early == Mode="Zero" /\ cap=0 /\ ~owned \* a scan stops on the first match
               left == IF early THEN <<Head(rows[1])>> ELSE rows[1] \* first parent's input
               first == IF take /\ Mode#"Flat" THEN Cut(left) ELSE left \* page or keep its rows
               second == IF take /\ Mode#"Flat" THEN Cut(rows[2]) ELSE rows[2] \* restart for book two
               children == IF Mode="Shared" THEN <<first,first>> ELSE <<first,second>> \* fresh offset
           IN rows' = IF outer /\ Mode#"Outer" THEN Tail(children) ELSE children \* independent book page
        /\ UNCHANGED <<outer,owned,skip,cap,counts>> \* do not recalculate counts on the display
Next == Count \/ Show                               \* consume exactly two stages
\* The traversal must finish with full counts and the requested slice for each visible book.
INV_Page == /\ (phase#"done" => ENABLED Next)        \* neither stage can get stuck
            /\ (phase="done" => /\ counts = <<3,3>> \* aggregates never see the slice
                                /\ rows = (IF outer THEN Tail(Page) ELSE Page)) \* observe each book independently
Spec == Init /\ [][Next]_vars                       \* run from uncounted input to display
================================================================================
