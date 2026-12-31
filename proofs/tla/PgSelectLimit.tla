---- MODULE PgSelectLimit ----
\* PostgreSQL zero means no rows. GraphQL zero means all rows. The bridge
\* must restrict the candidate documents before the GraphQL window runs.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs, translate_query and translate_page.
EXTENDS Naturals, Integers
CONSTANT ForwardZero, DropOuter   \* Two independent ways to lose a zero bound.
VARIABLES rows, offset, cap, outerZero \* A surrounding page can also forbid rows.

\* Exercise empty, partial and exhausted pages; -1 denotes an omitted limit.
Init == /\ rows \in 0..3
        /\ offset \in 0..4
        /\ cap \in -1..3
        /\ outerZero \in BOOLEAN  \* Some enclosing SELECT has LIMIT 0.
\* The statement is translated once, with no mutable cursor.
Next == UNCHANGED <<rows, offset, cap, outerZero>>

\* Skip at most the available documents.
Remaining(n) == IF offset >= n THEN 0 ELSE n - offset
\* SQL applies even a zero cap to the remaining rows.
Inner == IF cap = -1 \/ cap > Remaining(rows) THEN Remaining(rows) ELSE cap
\* No enclosing window can restore rows after an empty page.
Expected == IF outerZero THEN 0 ELSE Inner
\* A zero at either level calls for an empty document selection.
Empty == (cap = 0 /\ ~ForwardZero) \/ (outerZero /\ ~DropOuter)
\* An explicit empty document selection admits no candidates.
Candidates == IF Empty THEN 0 ELSE rows
\* The native planner only enforces positive bounds.
Actual == IF cap > 0 /\ cap < Remaining(Candidates) THEN cap ELSE Remaining(Candidates)
\* No page, including one with an offset, may leak or lose a row.
INV_Page == Actual = Expected
====
