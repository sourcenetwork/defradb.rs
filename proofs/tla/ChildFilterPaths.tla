\* A reader asks for posts by someone who wrote x. The planner must find y
\* by the same author too, but never z by a different author. Showing the
\* author's name must not reveal any fields used only to check the request.
\* Visit z between x and y to test changes of answer in both directions.
\* Rust: crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
\* Rust: crates/engine/query/src/planner/joins/selection_join.rs apply_selection_relation_join
\* Rust: crates/engine/query/src/planner/joins/relation_paths.rs relation_filter_paths
---- MODULE ChildFilterPaths ---- \* Follow the child's own predicate, not a root filter.
CONSTANT Fault \* Alter one decision per negative configuration.
VARIABLES kind, shown, wanted, post, stage, hops, evidence, keep, keys \* Plan and run one list.
vars == <<kind, shown, wanted, post, stage, hops, evidence, keep, keys>> \* State tuple.
Posts == {"x", "y", "z"} \* Each title identifies one post.
Author(p) == IF p = "z" THEN "B" ELSE "A" \* Only A has two posts.
Country(p) == IF p = "x" THEN "GB" ELSE "CA" \* Follow the publisher instead of returning to the author.
Visible == IF shown THEN {"title", "author.name"} ELSE {"title"} \* Exactly the requested keys.
Init == /\ kind \in {"siblings", "country", "json"} \* Choose two relations or a JSON object.
        /\ shown \in BOOLEAN /\ (shown => kind = "siblings") \* Only the author path overlaps this projection.
        /\ wanted \in IF kind = "country" THEN {"GB", "CA"} ELSE Posts \* Match either author's values.
        /\ post = "x" /\ stage = "plan" \* Begin before any join.
        /\ hops = 0 /\ evidence = {} /\ keep = FALSE /\ keys = {} \* No data read yet.
Plan == /\ stage = "plan" \* Decide how much of the predicate to fetch.
        /\ hops' = IF kind = "json" THEN (IF Fault = "overrun" THEN 2 ELSE 0) \* Properties are not joins.
                   ELSE IF Fault = "shallow" /\ ~shown THEN 1 \* Reproduce the first-hop-only loop.
                   ELSE IF Fault = "reuse" /\ shown THEN 0 ELSE 2 \* A projected name does not supply the list.
        /\ stage' = "join" /\ UNCHANGED <<kind, shown, wanted, post, evidence, keep, keys>> \* Start the scan.
Join == /\ stage = "join" \* Supply values to the matcher independently of rendering.
        /\ evidence' = IF kind = "json" THEN {post} \* The JSON leaf holds this title.
                       ELSE IF hops # 2 THEN {} \* Missing tail supplies no witness.
                       ELSE IF kind = "country" THEN {Country(post)} \* Distinct collections.
                       ELSE {p \in Posts : Author(p) = Author(post)} \* Fetch the whole inverse list.
        /\ stage' = "test" /\ UNCHANGED <<kind, shown, wanted, post, hops, keep, keys>> \* Ready to test.
Test == /\ stage = "test" \* Decide about this row only.
        /\ keep' = IF Fault = "sticky" /\ keep THEN TRUE ELSE wanted \in evidence \* Never reuse a previous hit.
        /\ keys' = IF Fault = "collision" /\ shown THEN {"title", "author.posts"} \* A helper overwrote the selection.
                   ELSE IF Fault = "inherit" /\ shown THEN Visible \cup {"author.posts"} ELSE Visible \* Don't render the tail twice.
        /\ stage' = "emit" /\ UNCHANGED <<kind, shown, wanted, post, hops, evidence>> \* Inspect the answer.
Advance == /\ stage = "emit" \* Continue even if this parent has no matches.
           /\ post' = CASE post = "x" -> "z" [] post = "z" -> "y" [] OTHER -> "x" \* Cycle across both owners.
           /\ stage' = "join" /\ UNCHANGED <<kind, shown, wanted, hops, evidence, keep, keys>> \* Reuse only the plan.
Next == Plan \/ Join \/ Test \/ Advance \* The same plan can handle any number of rows.
Spec == Init /\ [][Next]_vars \* Allow pauses at any stage.
Expected == CASE kind = "siblings" -> Author(wanted) = Author(post) \* Independent sibling oracle.
              [] kind = "country" -> Country(post) = wanted [] OTHER -> post = wanted \* Direct values.
\* Every match survives even if the reader asks to see only the title.
HiddenMatch == (stage = "emit" /\ ~shown /\ Expected) => keep \* Unselected hops must be available.
\* Asking for the author's name cannot cost the reader a matching post.
ProjectedMatch == (stage = "emit" /\ shown /\ Expected) => keep \* The visible name cannot replace evidence.
\* A nonmatching post stays out even if the previous post matched.
RejectMiss == (stage = "emit" /\ ~Expected) => ~keep \* Changing owners can reverse the answer.
\* A property of a JSON object never calls for another collection.
JsonStop == kind = "json" => hops = 0 \* No attempt to join properties.
\* A matching post includes every field the reader asked to see.
SelectedKeys == (stage = "emit" /\ keep) => Visible \subseteq keys \* Preserve requested fields.
\* No matching post shows fields requested only by the filter.
PrivateTail == (stage = "emit" /\ keep) => keys \subseteq Visible \* Do not add predicate fields.
==== \* End of selection model.
