---- MODULE PgConflictTarget ----
\* The bridge must understand the whole conflict rule before inserting a row.
\* A missing key column is an error. A supplied SQL NULL instead means the
\* row can be inserted without looking for or changing an existing row.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert.
EXTENDS Naturals, Sequences  \* Count and keep columns in their original order.
CONSTANT Mode  \* Green follows the bridge; each other choice plants one bug.
VARIABLES named, target, supplied, nulls, action  \* One request and one of its rows.

\* Try column lists in either order, an empty list, and a constraint name.
Init == /\ named \in BOOLEAN  \* A named constraint gives us no column list.
        /\ target \in (IF named THEN {<<>>} ELSE {<<>>, <<1>>, <<2>>, <<1,2>>, <<2,1>>})  \* Try both orders.
        /\ supplied \in SUBSET {1,2}  \* Either insert column can be missing.
        /\ nulls \in SUBSET supplied  \* Only supplied values can be SQL NULL.
        /\ action \in {"Nothing", "Update", "Where"}  \* Where adds a condition to UPDATE.

\* Translation only reads the request, so there is no second step.
Next == UNCHANGED <<named, target, supplied, nulls, action>>

\* A name supplies no column list. The Named bug treats it as a one-column key.
Columns == IF named /\ Mode = "Named" THEN <<1>> ELSE target
\* Look up each requested column without changing the order.
Resolved == SelectSeq(Columns, LAMBDA key: key \in supplied)
\* Stop rather than silently ignoring an update condition.
Accepted == /\ action # "Where" \/ Mode = "Where"
            /\ ~named \/ Mode = "Named"  \* Never guess a named key.
            /\ Len(Columns) > 0 \/ Mode = "Empty"  \* Require at least one column.
            /\ Resolved = Columns \/ Mode = "Drop"  \* Require all the columns.

\* Every accepted row has an insert. Only comparable keys need a lookup.
Comparable == \A i \in DOMAIN Resolved: Resolved[i] \notin nulls
\* An empty list of queries differs from one query with an empty filter.
Check == IF Accepted /\ (Comparable \/ Mode = "NullCheck")
         THEN <<Resolved>> ELSE <<>>  \* A NULL anywhere skips the lookup.
\* DO NOTHING never writes an existing row.
Update == IF Accepted /\ (Comparable \/ Mode = "NullUpdate")  \* Only a comparable key can match.
                      /\ (action # "Nothing" \/ Mode = "Nothing")  \* The Nothing bug ignores the requested skip.
          THEN IF Mode = "Different" THEN <<<<>>>> ELSE <<Resolved>>  \* Reuse the lookup filter.
          ELSE <<>>  \* SQL NULL also skips the update.

\* Accept exactly the supported actions with a complete, nonempty column list.
INV_Admission == Accepted <=> /\ ~named  \* No name resolution.
                              /\ action # "Where"  \* No conditional update.
                              /\ Len(target) > 0  \* No empty key.
                              /\ \A i \in DOMAIN target: target[i] \in supplied  \* No gaps.
\* A comparable key must appear in order in the lookup and any requested update.
INV_Both == (Accepted /\ Comparable) =>
            /\ Check = <<target>>  \* The lookup uses the whole key.
            /\ Update = (IF action = "Nothing" THEN <<>> ELSE <<target>>)  \* Same key if writing.
\* One SQL NULL in the requested key must leave only the insert.
INV_NullInsert == (Accepted /\ \E i \in DOMAIN Columns: Columns[i] \in nulls) =>
                  (Check = <<>> /\ Update = <<>>)  \* Neither operation exists.
====
