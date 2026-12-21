-------------------------- MODULE PgJoinAdmission --------------------------
\* A client asks first for column names and then for the rows of the same join.
\* Both requests must reject a broken statement before reading the first row.
\* A valid statement needs temporary space for the key and request and later space for
\* a lookup table and results. The two allocations do not live at the same time.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs describe_target, bridge/join.rs
\* translate_join and validate_with, handler/query_join/bind.rs BoundJoin::bind and handler/query_join.rs
\* key_predicate, WalkOn::build and handle_join. Sizes stand for charged bytes.
EXTENDS Naturals, Sequences \* Use small byte counts and ordered charges.
CONSTANT Bug \* Each red run changes one rule.
VARIABLES shape, description, execution, phase, used, cap \* Track one statement and its space.
vars == <<shape, description, execution, phase, used, cap>> \* All changing parts.
Init == /\ shape \in {"valid", "syntax", "wrappedWrite", "call", "types", "wide"} \* A valid join or one admission problem.
        /\ description = "" /\ execution = "" \* Neither request has been answered.
        /\ phase = 0 /\ used = 0 \* No storage is held before binding.
        /\ cap \in 0..10 \* Exercise exact fit and both sides of the cutoff.
Bind == CASE shape = "types" /\ Bug # "Coerce" -> "42883" \* No cross-family operator.
          [] shape = "syntax" -> "42601" \* WITH cannot hide a parser error.
          [] shape = "wrappedWrite" /\ Bug # "SkipCte" -> "42601" \* An unused WITH cannot discard a nested write.
          [] shape = "call" /\ Bug # "IgnoreArgs" -> "42601" \* A function is not a table.
          [] shape = "wide" /\ Bug # "Wrap" -> "54011" \* Count after expanding wildcards.
          [] OTHER -> "ok" \* The join may read rows only after both checks.
Describe == /\ description = "" \* Look at just the schema first.
            /\ description' = IF shape = "syntax" /\ Bug = "NoData" THEN "ok" ELSE Bind \* Use the same admission rule.
            /\ UNCHANGED <<execution, phase, used, shape, cap>> \* Do not fetch data.
Execute == /\ description # "" /\ execution = "" \* Now execute the same SQL.
           /\ execution' = Bind \* Save the binding result, separate from later memory errors.
           /\ phase' = IF Bind = "ok" THEN 1 ELSE 6 \* Reject before fetching any data.
           /\ UNCHANGED <<description, used, shape, cap>> \* Binding consumes no row storage.
Charges == <<2, 1, 6, 2, 6>> \* Fetched inputs, a key, the request, the index and the output.
Allocate == /\ phase \in 1..5 \* Consider the next allocation only.
            /\ LET base == IF phase = 4 /\ Bug # "Keep" THEN 2 ELSE used \* Drop the predicate before indexing.
                   total == base + Charges[phase] \* Work out the new peak before growing.
                   fits == total <= cap \/ (phase = 3 /\ Bug = "Late") \/ (phase = 5 /\ Bug = "EncodeFirst")
               IN /\ used' = IF fits THEN total ELSE used \* Never allocate past the cap.
                  /\ phase' = IF fits THEN phase + 1 ELSE 7 \* Seven means a memory refusal.
            /\ UNCHANGED <<shape, cap, description, execution>> \* The SQL did not change.
Next == Describe \/ Execute \/ Allocate \/ (phase >= 6 /\ UNCHANGED vars) \* Stop after success or refusal.
Spec == Init /\ [][Next]_vars \* Explore every bounded statement and allowance.
\* Both responses must have the right admission verdict, even when the tables are empty.
INV_Bind == execution # "" => \* Compare after execution has bound the join.
    /\ description = execution \* Do not describe a refused statement as valid.
    /\ execution = CASE shape = "valid" -> "ok" \* Only valid SQL can proceed.
                     [] shape = "types" -> "42883" \* Type errors are not syntax errors.
                     [] shape = "wide" -> "54011" \* Never wrap a signed field count.
                     [] OTHER -> "42601" \* Syntax and unsupported calls are refused.
\* Every live set fits, and space for discarded predicates is usable again.
INV_Space == used <= cap /\ (phase = 7 => cap < 10) \* The larger of the two peaks is ten.
=============================================================================
