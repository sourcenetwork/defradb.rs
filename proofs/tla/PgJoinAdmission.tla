-------------------------- MODULE PgJoinAdmission --------------------------
\* A client asks first for column names and then for the rows of the same join.
\* join_request includes escaped WHERE values in each request's charge.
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
        /\ cap \in 0..13 \* Exercise exact fit and both sides of the cutoff.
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
           /\ phase' = IF Bind = "ok" THEN 1 ELSE 8 \* Reject before fetching any data.
           /\ UNCHANGED <<description, used, shape, cap>> \* Binding consumes no row storage.
Charges == <<6, 2, 1, 6, 2, 2, 6>> \* Left request + rows, key, right request + rows, index, output.
Allocate == /\ phase \in 1..7 \* Consider the next allocation only.
            /\ LET base == CASE phase = 2 /\ Bug = "EarlyLeft" -> 0 \* Wrongly discard the left request mid-fetch.
                             [] phase = 3 /\ Bug # "Keep" -> 2 \* Retain the left rows after collection.
                             [] phase = 5 /\ Bug = "EarlyRight" -> 2 \* Wrongly discard the right request mid-fetch.
                             [] phase = 5 /\ Bug \notin {"Keep", "EarlyRight"} -> 2 + 6 \* Retain left rows and right request.
                             [] phase = 6 /\ Bug # "Keep" -> 2 + 2 \* Both inputs survive indexing.
                             [] OTHER -> used \* Earlier allocations still count.
                   total == base + Charges[phase] \* Work out the new peak before growing.
                   fits == total <= cap \/ (phase \in {1, 4} /\ Bug = "Late") \/ (phase = 7 /\ Bug = "EncodeFirst")
               IN /\ used' = IF fits THEN total ELSE used \* Never allocate past the cap.
                  /\ phase' = IF fits THEN phase + 1 ELSE 9 \* Nine means a memory refusal.
            /\ UNCHANGED <<shape, cap, description, execution>> \* The SQL did not change.
Next == Describe \/ Execute \/ Allocate \/ (phase >= 8 /\ UNCHANGED vars) \* Stop after success or refusal.
Spec == Init /\ [][Next]_vars \* Explore every bounded statement and allowance.
\* Both responses must have the right admission verdict, even when the tables are empty.
INV_Bind == execution # "" => \* Compare after execution has bound the join.
    /\ description = execution \* Do not describe a refused statement as valid.
    /\ execution = CASE shape = "valid" -> "ok" \* Only valid SQL can proceed.
                     [] shape = "types" -> "42883" \* Type errors are not syntax errors.
                     [] shape = "wide" -> "54011" \* Never wrap a signed field count.
                     [] OTHER -> "42601" \* Syntax and unsupported calls are refused.
\* Every live set fits, and space for discarded predicates is usable again.
INV_Space == /\ used <= cap \* Refuse before allocating.
             /\ (phase = 3 => 6 + 2 <= used) \* The left request is live through collection.
             /\ (phase = 6 => 2 + 6 + 2 <= used) \* The right fetch also retains the left rows.
             /\ (phase = 9 => cap < 12) \* Both inputs, index and output fit at twelve.
=============================================================================
