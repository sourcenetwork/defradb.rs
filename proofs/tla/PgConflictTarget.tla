---- MODULE PgConflictTarget ----
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert.
\* Each target position names an insert column with a supplied value, or
\* a missing lookup. Column names stand in for their equalities.
EXTENDS Naturals, Sequences
CONSTANT Mode
VARIABLES target, supplied

\* Include the reverse order, a partially available key and no target.
Init == /\ target \in {<<>>, <<1>>, <<2>>, <<1,2>>, <<2,1>>}
        /\ supplied \in SUBSET {1,2}

\* Translation is a pure decision over this input.
Next == UNCHANGED <<target, supplied>>

\* An incomplete predicate cannot be used even for the existence check.
Resolved == SelectSeq(target, LAMBDA key: key \in supplied)
Accepted == /\ Len(target) > 0 \/ Mode = "Empty"
            /\ Resolved = target \/ Mode = "Drop"
\* Both operations share one ordered predicate in the implementation.
Check == Resolved
Update == IF Mode = "Different" THEN <<>> ELSE Resolved

\* Reject incomplete input and accept every complete nonempty target.
INV_Admission == Accepted <=> (Len(target) > 0 /\ \A i \in DOMAIN target: target[i] \in supplied)
\* Neither operation may omit a key or change its position.
INV_Both == Accepted => (Check = target /\ Update = target)
====
