------------------------- MODULE PgTableRules -------------------------
\* A table declares a required column r and a unique column k. A statement inserts
\* one or more rows. Every row must have an r, and a row repeats no earlier row's k
\* unless that k is NULL. A refused row refuses the whole statement.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs translate_create_table;
\*       crates/database/db/src/collection/validation.rs validate_document;
\*       crates/database/db/src/index/manager/unique.rs.
\* Which rows the statement carries, and the types of the columns, are outside this model.
EXTENDS Naturals, Sequences
CONSTANT Mode                                   \* Each red run drops one guard.
NULL == 0                                       \* The absent value of a column; values are 1 and 2.
Rows == [k : {NULL, 1, 2}, r : {NULL, 1}]       \* Every row the columns allow.
Batches == UNION {[1..n -> Rows] : n \in 1..2}  \* The rows of one statement.
VARIABLES stored, work, rest, status, culprit, before
vars == <<stored, work, rest, status, culprit, before>> \* All state of the table.
Init == /\ stored = <<>>                        \* The table starts empty.
        /\ work = <<>>                          \* No statement is running.
        /\ rest = <<>>                          \* No rows are waiting.
        /\ status = "idle"                      \* Nothing ran yet.
        /\ culprit = "none"                     \* No row was refused.
        /\ before = <<>>                        \* The table before the statement.
\* Two rows collide on k. NULL never equals another value, NULL included.
Same(a, b) == IF Mode = "NullsEqual" THEN a.k = b.k ELSE a.k # NULL /\ a.k = b.k
Collides(w, row) == \E i \in 1..Len(w) : Same(w[i], row) \* An earlier row holds the k.
Admits(w, row) == /\ (Mode = "SkipRequired" \/ row.r # NULL) \* r must have a value.
                  /\ (Mode = "SkipUnique" \/ ~Collides(w, row)) \* k must not repeat.
Start == /\ status # "running" /\ Len(stored) <= 2 \* A new statement, on a small table.
         /\ \E b \in Batches : rest' = b        \* It carries these rows.
         /\ work' = stored /\ before' = stored  \* It begins from what is stored.
         /\ status' = "running" /\ culprit' = "none"
         /\ UNCHANGED stored                    \* Nothing is stored until it ends.
Step == /\ status = "running"                   \* Take the next row of the statement.
        /\ IF Admits(work, Head(rest))
           THEN /\ work' = Append(work, Head(rest)) \* The row joins the statement's rows.
                /\ rest' = Tail(rest)           \* One row fewer waits.
                /\ IF Tail(rest) = <<>>         \* The last row was accepted:
                   THEN /\ stored' = work'      \* the statement stores every row,
                        /\ status' = "done"
                   ELSE /\ status' = "running" /\ UNCHANGED stored
                /\ UNCHANGED <<culprit, before>>
           ELSE /\ status' = "refused"          \* A row broke a rule: the statement fails,
                /\ culprit' = Head(rest)        \* and the row is the reason.
                /\ stored' = IF Mode = "Partial" THEN work ELSE stored \* Wrong: keep earlier rows.
                /\ rest' = <<>>
                /\ UNCHANGED <<work, before>>
Next == Start \/ Step
Spec == Init /\ [][Next]_vars
\* No stored row lacks its required value.
INV_Required == \A i \in 1..Len(stored) : stored[i].r # NULL
\* No two stored rows hold the same k, but NULLs.
INV_Unique == \A i, j \in 1..Len(stored) : i < j => ~(stored[i].k # NULL /\ stored[i].k = stored[j].k)
\* A refusal is for a row that broke a rule: one without r, or one repeating a k.
INV_Justified == status = "refused" =>
                   (culprit.r = NULL \/ (culprit.k # NULL /\ \E i \in 1..Len(work) : work[i].k = culprit.k))
\* A refused statement leaves the table as it was.
INV_Atomic == status = "refused" => stored = before
=====================================================================
