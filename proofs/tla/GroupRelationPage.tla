------------------------- MODULE GroupRelationPage -------------------------
\* Rust: crates/engine/query/src/plan/type_join/type_join_many/children.rs scan_children_of, build_grouped_array
\* Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits
\* A reader asks for one rating group per author. A page of one group
\* can contain several books. The database must not stop at one book,
\* borrow another author's books or return the same group on page two.
EXTENDS Naturals, Sequences  \* Count positions in an ordered list of books.
CONSTANT Mode  \* The green run follows the database. Each red run plants one mistake.
VARIABLES author, offset, ordered,  \* Whose books, which page and which scan path?
          step, rows, page  \* Keep the current stage, books read and answer.
vars == <<author, offset, ordered, step, rows, page>>  \* One snapshot of the request and its progress.

\* Both authors have two four-star books. Only the first has five-star books.
Books == <<[owner |-> 1, rating |-> 4], [owner |-> 2, rating |-> 4],  \* One for each author.
           [owner |-> 1, rating |-> 4], [owner |-> 1, rating |-> 5],  \* Another four, then a five.
           [owner |-> 2, rating |-> 4], [owner |-> 1, rating |-> 5]>>  \* Both groups have late members.
Own(p) == SelectSeq(Books, LAMBDA b: b.owner = p)  \* Keep just this author's books, in order.
Members(s, score) == {i \in 1..Len(s) : s[i].rating = score}  \* Keep positions so equally rated books stay distinct.

\* The first group is rating four. The next is five, or empty for author two.
Init == /\ author \in 1..2 /\ offset \in 0..1 /\ ordered \in BOOLEAN  \* Try both authors, pages and scan paths.
        /\ step = "read" /\ rows = <<>> /\ page = {}  \* No books read or returned yet.
Stop == IF ordered THEN Mode = "Ordered" ELSE Mode = "Unordered"  \* Only a faulty scan stops at a book limit.

\* The scan supplies rows, not groups. A prime means "after this step".
Scan == /\ step = "read" /\ step' = "group"  \* Hand the books to the grouping stage.
        /\ rows' = IF Stop THEN SubSeq(Own(author),1,offset+1)  \* The bug treats one group as one book.
                   ELSE IF Mode = "Mix" THEN Books ELSE Own(author)  \* Mixing authors is a separate mistake.
        /\ UNCHANGED <<author,offset,ordered,page>>  \* No answer until the groups are ready.
\* Pick one group. The example has only two possible ratings, in order of first appearance.
Group == /\ step = "group" /\ step' = "done"  \* Finish with one page.
         /\ page' = Members(rows, IF Mode = "Offset" THEN 4 ELSE 4+offset)  \* Ignoring the offset repeats the first group.
         /\ UNCHANGED <<author,offset,ordered,rows>>  \* Use only the books the scan supplied.
Next == Scan \/ Group  \* Each stage runs only when it is its turn.

\* The selected group must contain exactly the same members as a fresh look at all this author's books.
INV_Members == step = "done" => page = Members(Own(author),4+offset)  \* Compare positions, not just the group label.
Spec == Init /\ [][Next]_vars  \* Start with each request and follow both steps.
================================================================================
