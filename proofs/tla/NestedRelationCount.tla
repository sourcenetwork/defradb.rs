------------------------- MODULE NestedRelationCount -------------------------
\* Rust: crates/engine/query/src/planner/joins/aggregate_joins.rs apply_aggregate_joins
\* Rust: crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
\* Rust: crates/engine/query/src/plan/aggregate/count.rs accumulate_from_group
\* Two books share the author's output name "total". One has three chapters;
\* the other has none. A visible chapter, a filtered input and the full list
\* occupy different slots. A new count must start at zero for each book.
EXTENDS Integers, Sequences                       \* missing values use a negative sentinel
CONSTANT Mode                                  \* one changed decision per red run
VARIABLES books, pos, slots, answer, root        \* visit the two books in either order
vars == <<books,pos,slots,answer,root>>          \* the full traversal state
Inputs(book) == IF book = "Atlas" THEN          \* display, filtered, all, second list
                   << <<1>>, <<2,3>>, <<1,2,3>>, <<4>> >>  \* Atlas has three chapters and one note
                ELSE << <<>>, <<>>, <<>>, <<>> >>  \* the empty sibling still renders zero
Init == /\ books \in {<<"Atlas","Blank">>, <<"Blank","Atlas">>}  \* exercise both visit orders
        /\ pos = 1 /\ slots = <<>>               \* no joined row yet
        /\ answer = <<>> /\ root = 2             \* the outer count is already known
Join == /\ pos <= Len(books) /\ slots = <<>>     \* one row at a time
        /\ slots' = Inputs(books[IF Mode = "Reuse" THEN 1 ELSE pos])  \* join this owner
        /\ UNCHANGED <<books,pos,answer,root>>    \* postpone rendering until inputs exist
Render ==                                        \* project the joined book
    /\ slots # <<>>                              \* a joined book, even with no chapters
    /\ LET start == IF Mode = "Carry" /\ pos > 1 THEN answer[pos-1].total ELSE 0  \* reset per book
           n == start + Len(slots[3])            \* use all chapters, not the visible subset
           filtered == Len(slots[IF Mode = "Display" THEN 1 ELSE 2]) \* private filter
           combined == n + IF Mode = "DropTarget" THEN 0 ELSE Len(slots[4])  \* add the note count
           count == IF Mode = "Omit" \/ (Mode = "Null" /\ n = 0) THEN -1 ELSE n  \* absent, not zero
           row == [name |-> books[pos], total |-> count, later |-> filtered, both |-> combined, \* visible fields
                   leaked |-> IF Mode = "Leak" THEN slots[3] ELSE <<>>] \* render no private array
       IN /\ answer' = Append(answer,row)        \* keep this book's own result
          /\ root' = IF Mode = "Clobber" THEN n ELSE root  \* separate alias scopes
    /\ pos' = pos + 1 /\ slots' = <<>>           \* discard all transient inputs
    /\ UNCHANGED books                           \* the source remains fixed
Next == Join \/ Render                           \* stop after both books
Expected(book) == IF book = "Atlas" THEN         \* direct reads, independent of slot numbering
    [name |-> book, total |-> 3, later |-> 2, both |-> 4, leaked |-> <<>>] \* include the note only in both
  ELSE [name |-> book, total |-> 0, later |-> 0, both |-> 0, leaked |-> <<>>] \* Blank has no children
\* Every book shows exactly its own counts and the author keeps the count of books.
INV_Row == /\ root = 2                           \* no child may replace the parent's count
           /\ answer = [i \in 1..(pos-1) |-> Expected(books[i])] \* every rendered prefix agrees
Spec == Init /\ [][Next]_vars                    \* join and render from the selected traversal
================================================================================
