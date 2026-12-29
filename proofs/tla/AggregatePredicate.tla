\* A scan must wait for a publisher before asking about its rank. After the
\* join, logical clauses still see the publisher; only array entries are raw
\* numbers. A bad comparison must not quietly become a missing book.
\* Rust: crates/engine/query/src/planner/joins/aggregate_joins.rs apply_aggregate_joins
\* Rust: crates/engine/query/src/mapper/filter/json_match.rs matches_json_object_at_depth, matches_scalar_value_at_depth
\* Rust: crates/engine/query/src/plan/aggregate/target_items.rs select_target_items
---- MODULE AggregatePredicate ---- \* Check one book or array element at a time.
CONSTANT Fault \* Choose one broken rule, or none for the correct implementation.
VARIABLES target, score, clause, phase, answer \* Record the input, stage and matcher result.
vars == <<target, score, clause, phase, answer>> \* All the facts held between steps.
Rank == IF score = 1 THEN 5 ELSE 1 \* Each book has a publisher whose rank differs from its score.
Decision(pass) == IF pass THEN "keep" ELSE "skip" \* Give each successful outcome a name distinct from an error.
Wrapped == clause \in {"and", "or", "not"} \* A wrapper can hide the field name from a shallow check.
Init == /\ target \in {"book", "publisher", "array"} \* Try a direct field, joined field, or inline number.
        /\ score \in {1, 5} \* Try both sides of the cutoff.
        /\ clause \in {"direct", "and", "or", "not", "null", "bad"} \* Include absent and invalid operands.
        /\ phase = "plan" \* No joins have run yet.
        /\ answer = "pending" \* No matcher has answered.
Plan == /\ phase = "plan" \* Decide whether the raw scan can test the predicate.
        /\ phase' = IF target = "publisher" /\ ~(Fault = "early" /\ Wrapped) \* A hidden rank still needs its join.
                     THEN "join" ELSE "scan" \* Local fields are ready without a join.
        /\ UNCHANGED <<target, score, clause, answer>> \* Scheduling changes no input.
Match == /\ phase \in {"scan", "join"} \* The scan or the joined row now supplies the value.
         /\ LET scalar == (target = "array" /\ Fault # "array") \/ \* Inline entries use the scalar matcher.
                          (target # "array" /\ Wrapped /\ Fault = "scalar") \* Plant the shallow-key bug.
                number == IF target = "publisher" THEN Rank ELSE score \* Read the right number.
                pass == IF clause = "not" THEN number = 1 ELSE number = 5 \* Only negation reverses the test.
            IN answer' = IF clause = "bad" \/ scalar # (target = "array") THEN "error" \* A wrong matcher cannot evaluate the clause.
                         ELSE Decision(IF clause = "null" THEN Fault # "null" ELSE pass) \* Ignore a missing logical operand.
         /\ phase' = "matched" \* The result still needs to reach the caller.
         /\ UNCHANGED <<target, score, clause>> \* Keep the same input throughout.
Finish == /\ phase = "matched" \* Forward the matcher's decision.
          /\ answer' = IF Fault = "swallow" /\ answer = "error" THEN "skip" ELSE answer \* Only a broken caller hides errors.
          /\ phase' = "done" \* The caller can now include or skip the row, or fail.
          /\ UNCHANGED <<target, score, clause>> \* The original input remains available for checking.
Next == Plan \/ Match \/ Finish \/ (phase = "done" /\ UNCHANGED vars) \* A completed request can rest.
Spec == Init /\ [][Next]_vars \* Start with any example and follow the stages in order.
\* No publisher predicate is pushed into the book scan.
WaitForJoin == target = "publisher" => phase # "scan" \* A scan lacks the rank.
\* A valid object predicate returns the answer for its own field.
ObjectAnswer == (phase = "done" /\ target # "array" /\ clause \notin {"bad", "null"}) => \* Check only real comparisons.
                answer = Decision((IF target = "publisher" THEN score = 1 ELSE score = 5) # (clause = "not")) \* Reverse only for negation.
\* A valid array predicate compares the number directly.
ArrayAnswer == (phase = "done" /\ target = "array" /\ clause \notin {"bad", "null"}) => \* Check only scalar comparisons.
               answer = Decision((score = 5) # (clause = "not")) \* Negation keeps the smaller number.
\* A missing logical operand cannot exclude a row.
NullIgnored == (phase = "done" /\ clause = "null") => answer = "keep" \* An absent test passes.
\* A failed comparison reaches the caller as an error.
ErrorReported == (phase = "done" /\ clause = "bad") => answer = "error" \* Failure is not false.
==== \* End of the aggregate selection model.
