------------------------- MODULE NestedListWindow -------------------------
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits, collect, apply
\* Rust: crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan
\* Rust: crates/engine/query/src/mapper/types.rs Limit::relation_bound
\* Rust: crates/engine/query/src/planner/joins/selection.rs build_selection_join_info
\* Rust: crates/engine/query/src/query_parse/parser.rs push_unique, same_relation_arguments, same_aggregate_arguments
\* Two requests for one output key can add columns to the same page, but
\* asking for different pages under that key must fail before counting.
\* An aggregate can name its inputs in either order. Keep the first order,
\* matching each input once and never losing a filter supplied by a variable.
\* A chapter can point to one book, whose own chapters still need paging.
\* Two books have three chapters each. Each chapter list takes its own page
\* after the full counts are read. An outer page may hide the first book.
\* A list already paged by a group or a general join is not sliced twice.
EXTENDS Naturals, Sequences                           \* count and slice ordered children
CONSTANT Mode                                       \* one bad decision per red run
VARIABLES outer, owner, skip, cap, phase, counts, rows, other, fields \* two requests and their shared result
vars == <<outer,owner,skip,cap,phase,counts,rows,other,fields>> \* all mutable state
Book == <<"books","literal">>                       \* the name and source of a filter
Article == <<"articles","literal">>                 \* a second target with a different name
Same(a,b) == a=b \/ (Mode="Filter" /\ a[1]=b[1])  \* keep validation inputs as well as names
Combine(a,b) ==                                     \* match the two arguments without sorting the first request
    IF \E i,j \in 1..2 :                            \* find both positions in the second request
        /\ i#j \/ Mode="Reuse"                       \* each second-request slot is consumed once
        /\ i=1 \/ Mode#"Position"                    \* a name may be in either position
        /\ Same(a[1],b[i]) /\ Same(a[2],b[j])        \* both targets must match
    THEN a ELSE <<>>                                \* keep the first order or reject the repeat
KeepBare(first,second) ==                            \* each flag says whether a scalar was requested without an alias
    CASE Mode="FirstOnly" -> first                   \* forget a later unaliased selection
      [] Mode="Invent" -> TRUE                       \* mistake two self-aliases for an unaliased field
      [] OTHER -> IF second THEN TRUE ELSE first     \* a later alias cannot erase an earlier bare field
\* A merged scalar is unaliased exactly when at least one original selection was.
INV_Bare == phase="parse" =>                         \* check the selection while merging response keys
    \A first,second \in BOOLEAN :                    \* test both orders and both equal pairs
        KeepBare(first,second) = (first \/ second)   \* do not invent or lose the bare selection
\* A repeated aggregate keeps its original targets once each, with the same filter inputs.
INV_Targets == phase="parse" =>                      \* check the parser before any rows are read
    LET both == <<Book,Article>> IN                  \* the user's first request
    /\ Combine(both,<<Article,Book>>) = both         \* reordered arguments agree
    /\ Combine(<<Book,Book>>,both) = <<>>            \* one book cannot match twice
    /\ Combine(both,<< <<"books","variable">>,Article >>) = <<>> \* do not lose a variable
Books == IF outer="object" THEN << <<1,2,3>> >> ELSE << <<1,2,3>>, <<4,5,6>> >> \* one object or a list
Cut(xs) == SubSeq(xs,skip+1,IF cap=0 \/ skip+cap>Len(xs) THEN Len(xs) ELSE skip+cap) \* clip at the last match
Expected(xs) == IF skip>=Len(xs) THEN <<>> ELSE     \* an independent suffix and cap
    LET rest == SubSeq(xs,skip+1,Len(xs)) IN        \* first consume the offset
    IF cap=1 THEN <<Head(rest)>> ELSE rest           \* one row or all remaining rows
Page == [i \in DOMAIN Books |-> Expected(Books[i])] \* expected independent answers
Init == /\ outer \in {"object","all","tail"}         \* a single book, a list, or a paged list
        /\ owner \in {"group","join","deferred"}     \* which step is responsible for the inner page
        /\ skip \in {0,1,3} /\ cap \in {0,1,3}       \* unbounded, bounded and exhausted
        /\ other \in {"title","book","conflict","bare"} \* repeat, extend, change offset or omit the children
        /\ phase="parse" /\ fields={"title"} /\ counts = <<>> \* start with one request
        /\ rows=(IF owner="deferred" THEN Books ELSE Page) \* only deferred lists start unsliced
Merge == /\ phase="parse"                            \* the second request has the same key
         /\ phase'=IF other="bare" THEN (IF Mode="Shape" THEN "rejected" ELSE "missing children") \* distinguish shape
                   ELSE IF other="conflict" /\ Mode#"Conflict" THEN "rejected" ELSE "count" \* only one offset is possible
         /\ fields'=IF Mode="Overwrite" THEN {other} ELSE fields \cup {other} \* combine both projections
         /\ UNCHANGED <<outer,owner,skip,cap,counts,rows,other>> \* mapping does not consume rows
Count == /\ phase="count" /\ phase'="display"       \* reductions precede the display
         /\ counts' = [i \in DOMAIN Books |-> IF Mode="Early" THEN Len(Page[i]) ELSE Len(Books[i])] \* full inputs
         /\ UNCHANGED <<outer,owner,skip,cap,rows,other,fields>> \* counting does not consume rows
Show == /\ phase="display" /\ phase'="done"          \* prepare this parent's response
        /\ LET take == owner="deferred" \/ (owner="join" /\ Mode="Twice") \* a join pages its own matches
                       \/ (owner="group" /\ Mode="Group") \* a group pages its own members
               descend == IF outer="object" THEN Mode#"Object" ELSE Mode#"Flat" \* walk through objects and arrays
               early == Mode="Zero" /\ cap=0 /\ owner="deferred" \* a scan stops on the first match
               input(i) == IF early THEN <<Head(rows[i])>> ELSE rows[i] \* each parent's input
               show(i) == IF take /\ descend THEN Cut(input(i)) ELSE input(i) \* apply only the deferred page
               children == [i \in DOMAIN rows |-> show(IF Mode="Shared" THEN 1 ELSE i)] \* restart for each book
               result == IF Mode="Repeat" /\ owner="deferred" /\ other="book" \* one page per key
                         THEN [i \in DOMAIN children |-> Cut(children[i])] ELSE children \* do not take a second page
           IN rows' = IF outer="tail" /\ Mode#"Outer" THEN Tail(result) ELSE result \* independent book page
        /\ UNCHANGED <<outer,owner,skip,cap,counts,other,fields>> \* display keeps the projection and counts
Next == Merge \/ Count \/ Show                      \* parse, then count and display if accepted
\* The traversal must reject an ambiguous page or finish with both projections and one slice per visible book.
INV_Page == /\ (phase \notin {"done","rejected","missing children"} => ENABLED Next) \* no intermediate stage can get stuck
            /\ (phase#"parse" => ((phase="rejected") <=> (other="conflict"))) \* refuse precisely the conflicting offset
            /\ (phase#"parse" => ((phase="missing children") <=> (other="bare"))) \* name a missing projection
            /\ (phase="done" => /\ fields={"title",other} \* neither request overwrites the other
                                /\ counts = [i \in DOMAIN Books |-> 3] \* aggregates never see the slice
                                /\ rows = (IF outer="tail" THEN Tail(Page) ELSE Page)) \* observe each book independently
Spec == Init /\ [][Next]_vars                       \* run from uncounted input to display
================================================================================
