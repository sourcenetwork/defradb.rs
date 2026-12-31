------------------------- MODULE PgUniqueBuild -------------------------
\* A unique index on column k is made over a table whose rows may already repeat a k. The
\* caller reads some of the rows, and the build reads all of them. A statement outside a
\* transaction checks the rows the caller reads, commits, and then checks what the build made
\* of the index it created: that index, and no other, is dropped by the node and the statement
\* refused when the build could not fill it, whatever the caller may delete. A statement that
\* made no index (IF NOT EXISTS on one that exists) looks at none. A statement that succeeds
\* leaves an index that enforces the rule. The statement's other operation (a column added by
\* the same ALTER TABLE) commits with it and stays when the index is refused: the one limit
\* of "all or none".
\* Rust: crates/database/pg-compat/src/handler/ddl.rs
\*       (create_index_in, refuse_duplicates, refuse_unbuilt, drop_unbuilt).
\* The contents of the key and the order of rows are outside this model.
EXTENDS Naturals, Sequences
CONSTANT Mode                                   \* Each red run drops one guard.
NULL == 0                                       \* The absent value of a column; values are 1 and 2.
Cells == [k : {NULL, 1, 2}, seen : BOOLEAN]     \* A row, and whether the caller reads it.
Tables == UNION {[1..n -> Cells] : n \in 0..3}  \* Every table the model reaches.
VARIABLES rows, index, other, other0, mayDelete, noop, sibling, phase, outcome
vars == <<rows, index, other, other0, mayDelete, noop, sibling, phase, outcome>>
Init == /\ rows \in Tables
        /\ index = "none"                       \* The index this statement makes.
        /\ other \in {"none", "failed"}         \* Another index of the table, from before.
        /\ other0 = other
        /\ mayDelete \in BOOLEAN                \* Whether the caller holds delete-index.
        /\ noop \in BOOLEAN                     \* IF NOT EXISTS on an index that exists.
        /\ sibling = "none"                     \* The statement's other operation.
        /\ phase = "idle" /\ outcome = "none"
\* Two rows of the sequence hold one non-NULL k.
Repeats(rs) == \E i, j \in 1..Len(rs) : i < j /\ rs[i].k # NULL /\ rs[i].k = rs[j].k
Read(c) == c.seen
Seen == SelectSeq(rows, Read)                   \* The rows the caller reads.
Check == /\ phase = "idle"                      \* Before the commit, on the rows the caller reads.
         /\ IF noop
            THEN /\ phase' = "committed" /\ outcome' = outcome \* Nothing is made.
            ELSE IF Repeats(Seen) /\ Mode # "LateCheck" \* Only the bug commits first.
                 THEN /\ phase' = "done" /\ outcome' = "refused" \* A duplicate: nothing is made.
                 ELSE /\ phase' = "checked" /\ outcome' = outcome
         /\ UNCHANGED <<rows, index, other, other0, mayDelete, noop, sibling>>
Commit == /\ phase = "checked"                  \* The commit builds the index over every row.
          /\ index' = IF Repeats(rows) THEN "failed" ELSE "built"
          /\ sibling' = "added"
          /\ phase' = "committed"
          /\ UNCHANGED <<rows, other, other0, mayDelete, noop, outcome>>
\* The node drops the index it made, as itself. A caller without delete-index is no reason to
\* keep it (DropAsCaller), and an index the statement did not make is not its to drop
\* (DropAnyFailed).
Verify == /\ phase = "committed"                \* After the commit, on what the build made.
          /\ IF index = "failed" /\ Mode # "NoVerify"
             THEN index' = IF \/ Mode = "KeepFailed"
                              \/ (Mode = "DropAsCaller" /\ ~mayDelete)
                           THEN "failed" ELSE "none"
             ELSE index' = index
          /\ other' = IF Mode = "DropAnyFailed" THEN "none" ELSE other
          /\ outcome' = IF /\ Mode # "NoVerify"
                           /\ \/ index = "failed"
                              \/ (Mode = "DropAnyFailed" /\ other = "failed")
                        THEN "refused" ELSE "ok"
          /\ phase' = "done" /\ UNCHANGED <<rows, other0, mayDelete, noop, sibling>>
Next == Check \/ Commit \/ Verify
Spec == Init /\ [][Next]_vars
\* A statement that made an index and succeeded left one that is built and enforces the rule.
INV_Enforces == (phase = "done" /\ outcome = "ok" /\ ~noop) => (index = "built" /\ ~Repeats(rows))
\* A refused statement left no index it made, built or not.
INV_Refused == (phase = "done" /\ outcome = "refused") => index = "none"
\* A statement does not change an index it did not make, and a statement that made none is
\* never refused for one.
INV_OthersUntouched == phase = "done" => (other = other0 /\ (noop => outcome = "ok"))
\* Nothing of a statement refused before its commit is left; after it, the other operation is.
INV_SiblingWithCommit == (phase = "done" /\ outcome = "refused") =>
                           ((sibling = "added") <=> ~Repeats(Seen))
=====================================================================
