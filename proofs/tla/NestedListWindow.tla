------------------------- MODULE NestedListWindow -------------------------
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits, collect, apply
\* Rust: crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan
\* Rust: crates/engine/query/src/query_parse/parser.rs push_unique, same_relation_arguments
\* Two requests for one output key can add columns to the same page, but
\* asking for different pages under that key must fail before counting.
\* Two books have three chapters each. Each chapter list takes its own page
\* after the full counts are read. An outer page may hide the first book.
\* A list already paged by a group or a general join is not sliced twice.
EXTENDS Naturals, Sequences                           \* count and slice ordered children
CONSTANT Mode                                       \* one bad decision per red run
VARIABLES outer, owned, skip, cap, phase, counts, rows, other, fields \* two requests and their shared result
vars == <<outer,owned,skip,cap,phase,counts,rows,other,fields>> \* all mutable state
Books == << <<1,2,3>>, <<4,5,6>> >>                  \* sorted child lists
Cut(xs) == SubSeq(xs,skip+1,IF cap=0 \/ skip+cap>Len(xs) THEN Len(xs) ELSE skip+cap) \* clip at the last match
Expected(xs) == IF skip>=Len(xs) THEN <<>> ELSE     \* an independent suffix and cap
    LET rest == SubSeq(xs,skip+1,Len(xs)) IN        \* first consume the offset
    IF cap=1 THEN <<Head(rest)>> ELSE rest           \* one row or all remaining rows
Page == <<Expected(Books[1]),Expected(Books[2])>>    \* expected independent answers
Init == /\ outer \in BOOLEAN /\ owned \in BOOLEAN    \* another owner can page first
        /\ skip \in {0,1,3} /\ cap \in {0,1,3}       \* unbounded, bounded and exhausted
        /\ other \in {"title","book","conflict"}    \* repeat, extend, or give a different offset
        /\ phase="parse" /\ fields={"title"} /\ counts = <<>> \* start with one request
        /\ rows=(IF owned THEN Page ELSE Books)     \* only deferred lists start unsliced
Merge == /\ phase="parse"                            \* the second request has the same key
         /\ phase'=IF other="conflict" /\ Mode#"Conflict" THEN "rejected" ELSE "count" \* only one offset is possible
         /\ fields'=IF Mode="Overwrite" THEN {other} ELSE fields \cup {other} \* combine both projections
         /\ UNCHANGED <<outer,owned,skip,cap,counts,rows,other>> \* mapping does not consume rows
Count == /\ phase="count" /\ phase'="display"       \* reductions precede the display
         /\ counts' = IF Mode="Early" THEN <<Len(Page[1]),Len(Page[2])>> ELSE <<3,3>> \* full inputs
         /\ UNCHANGED <<outer,owned,skip,cap,rows,other,fields>> \* counting does not consume rows
Show == /\ phase="display" /\ phase'="done"          \* prepare this parent's response
        /\ LET take == ~owned \/ Mode="Twice"         \* only deferred lists
               early == Mode="Zero" /\ cap=0 /\ ~owned \* a scan stops on the first match
               left == IF early THEN <<Head(rows[1])>> ELSE rows[1] \* first parent's input
               first == IF take /\ Mode#"Flat" THEN Cut(left) ELSE left \* page or keep its rows
               second == IF take /\ Mode#"Flat" THEN Cut(rows[2]) ELSE rows[2] \* restart for book two
               children == IF Mode="Shared" THEN <<first,first>> ELSE <<first,second>> \* fresh offset
               result == IF Mode="Repeat" /\ ~owned /\ other="book" THEN <<Cut(first),Cut(second)>> ELSE children \* one page per key
           IN rows' = IF outer /\ Mode#"Outer" THEN Tail(result) ELSE result \* independent book page
        /\ UNCHANGED <<outer,owned,skip,cap,counts,other,fields>> \* display keeps the projection and counts
Next == Merge \/ Count \/ Show                      \* parse, then count and display if accepted
\* The traversal must reject an ambiguous page or finish with both projections and one slice per visible book.
INV_Page == /\ (phase \notin {"done","rejected"} => ENABLED Next) \* no intermediate stage can get stuck
            /\ (phase#"parse" => ((phase="rejected") <=> (other="conflict"))) \* refuse precisely the conflicting request
            /\ (phase="done" => /\ fields={"title",other} \* neither request overwrites the other
                                /\ counts = <<3,3>> \* aggregates never see the slice
                                /\ rows = (IF outer THEN Tail(Page) ELSE Page)) \* observe each book independently
Spec == Init /\ [][Next]_vars                       \* run from uncounted input to display
================================================================================
