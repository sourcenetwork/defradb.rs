\* A scan must wait for a publisher before asking about its rank. After the
\* join, logical clauses still see the publisher; only array entries are raw
\* numbers. A bad comparison must not quietly become a missing book.
\* Rust: crates/engine/query/src/planner/joins/aggregate_joins.rs apply_aggregate_joins
\* Rust: crates/engine/query/src/mapper/filter/json_match.rs matches_json_object_at_depth, matches_scalar_value_at_depth
\* Rust: crates/engine/query/src/plan/aggregate/target_items.rs select_target_items
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
---- MODULE AggregatePredicate ---- \* Check each matcher and the window on joined books.
EXTENDS Sequences \* An ordered page can start with a null score.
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
         /\ target # "average" \* The ordered average uses a page rather than a single comparison.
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
\* Three books in position order all have publishers. The first has no score.
AverageStart == /\ target = "average" /\ score = 10 /\ clause \in {"first", "next"} \* Try both offsets.
                /\ phase = "join" /\ answer = "pending" \* The publisher condition is deferred.
Page == /\ target = "average" /\ phase = "join" \* Evaluate only on joined rows.
        /\ LET books == <<"null", "ten", "twenty">> \* Values in position order.
               eligible == IF Fault = "page" THEN books ELSE SelectSeq(books, LAMBDA v : v # "null") \* Drop nulls first.
           IN answer' = eligible[IF clause = "first" THEN 1 ELSE 2] \* Limit one, offset zero or one.
        /\ phase' = "done" /\ UNCHANGED <<target, score, clause>> \* Return the selected score.
Next == Plan \/ Match \/ Page \/ Finish \/ (phase = "done" /\ UNCHANGED vars) \* A completed request can rest.
Spec == (Init \/ AverageStart) /\ [][Next]_vars \* Start with any example and follow the stages in order.
AveragePage == (phase = "done" /\ target = "average") => \* A null never occupies a slot.
               answer = (IF clause = "first" THEN "ten" ELSE "twenty") \* The first two non-null scores.
\* No publisher predicate is pushed into the book scan.
WaitForJoin == target = "publisher" => phase # "scan" \* A scan lacks the rank.
\* A valid object predicate returns the answer for its own field.
ObjectAnswer == (phase = "done" /\ target \in {"book", "publisher"} /\ clause \notin {"bad", "null"}) => \* Check only real comparisons.
                answer = Decision((IF target = "publisher" THEN score = 1 ELSE score = 5) # (clause = "not")) \* Reverse only for negation.
\* A valid array predicate compares the number directly.
ArrayAnswer == (phase = "done" /\ target = "array" /\ clause \notin {"bad", "null"}) => \* Check only scalar comparisons.
               answer = Decision((score = 5) # (clause = "not")) \* Negation keeps the smaller number.
\* A missing logical operand cannot exclude a row.
NullIgnored == (phase = "done" /\ clause = "null") => answer = "keep" \* An absent test passes.
\* A failed comparison reaches the caller as an error.
ErrorReported == (phase = "done" /\ clause = "bad") => answer = "error" \* Failure is not false.
==== \* End of the aggregate selection model.
