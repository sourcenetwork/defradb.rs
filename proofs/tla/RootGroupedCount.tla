\* A root count can read a stored link directly. In the opposite direction it
\* must look up the readable authors before counting distinct keys. Try two
\* different links and two missing ones, then vary the filter and permissions.
\* Rust: crates/engine/query/src/runner/query/select.rs execute_select_attempt
\* Rust: crates/engine/query/src/runner/query/aggregate.rs execute_top_level_aggregate_with_planner, distinct_group_count
\* Rust: crates/engine/query/src/planner/joins/secondary_id.rs apply_secondary_id_joins
---- MODULE RootGroupedCount ---- \* Model one request at a time.
EXTENDS FiniteSets, Naturals \* Count each distinct key once.
CONSTANT Fault \* Pick one broken rule or the correct behavior.
VARIABLES key, kept, readable, phase, keys \* Record the request, its stage and its result.
vars == <<key, kept, readable, phase, keys>> \* Track all state through the request.
Linked == {1, 2} \* The first two books have distinct authors, numbered like their books.
Books == Linked \cup {3, 4} \* The last two books have no author.
Reverse == key # "published" \* Only a book needs to look up a link on another row.
Init == /\ key \in {"author", "_authorID", "published"} \* Try both spellings and a stored link.
        /\ kept \in SUBSET (IF Reverse THEN Books ELSE Linked) \* Any subset can pass the root filter.
        /\ readable \in SUBSET Linked \* Some authors may be invisible to the join.
        /\ phase = "start" \* No route has been chosen.
        /\ keys = {} \* No values have been read.
Route == /\ phase = "start" \* Choose where to get the keys.
         /\ phase' = IF Reverse /= (Fault = key) THEN "join" ELSE "scan" \* A broken route swaps the source for one spelling.
         /\ UNCHANGED <<key, kept, readable, keys>> \* Routing alone adds no values.
Lookup(b) == IF phase = "scan" THEN (IF Reverse THEN 0 ELSE b) \* Zero stands for a missing ID.
             ELSE IF Fault = "omit" THEN 0 \* A planner that omits the projected ID finds nothing.
             ELSE IF Fault = "split" /\ b \notin readable THEN b \* A broken null key separates unlinked rows.
             ELSE IF b \in readable \/ (Fault = "leak" /\ b \in Linked) THEN b ELSE 0 \* Join only a readable author.
Collect == /\ phase \in {"join", "scan"} \* The route now supplies the ID for each row.
           /\ LET rows == IF Reverse /\ Fault = "filter" THEN Books ELSE kept \* A lost filter adds rejected books.
              IN keys' = {Lookup(b) : b \in rows} \* A set merges all missing links under zero.
           /\ phase' = "done" \* Count the resulting distinct keys.
           /\ UNCHANGED <<key, kept, readable>> \* Keep the original request for comparison.
Next == Route \/ Collect \/ (phase = "done" /\ UNCHANGED vars) \* The final answer can rest.
Spec == Init /\ [][Next]_vars \* Explore every request and both stages.
\* Each retained readable link contributes one group. All other books together add at most one.
ReverseCount == (Reverse /\ phase = "done") => \* Compare the computed count with the visible partition.
                Cardinality(keys) = Cardinality(kept \cap readable) + (IF kept \subseteq readable THEN 0 ELSE 1) \* Count the shared null only when needed.
\* Stored links are already present on the filtered authors.
StoredCount == (~Reverse /\ phase = "done") => Cardinality(keys) = Cardinality(kept) \* Every retained author has a different book.
==== \* End of the grouped count model.
