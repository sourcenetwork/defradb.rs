\* A wrote x and y. B wrote z. A reader looks for posts by whoever wrote x,
\* then asks for just the IDs of that author's posts. The database must keep
\* both x and y, never z, and hide the titles inside the list. The reader
\* can also start with users and look for a name through each post's author.
\* Rust: crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs
\* Rust: crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
\* Rust: crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan
\* Rust: crates/engine/query/src/mapper/filter/eval_relation.rs eval_relation_conditions_at_depth
\* Rust: crates/engine/query/src/runner/query/nested.rs collect, project
\* Rust: crates/engine/query/src/document/mapping.rs score_output_index
\* Rust: crates/engine/query/src/runner/query/relation_aggregate.rs compute_relation_aggregates
---- MODULE RootFilterProjection ---- \* Observe a sequence of requests over the same data.
EXTENDS Sequences \* Keep siblings in the order supplied by the join.
CONSTANT Fault \* Select one broken behavior, or none.
VARIABLES root, reverse, shape, previous, phase, joined, matched, result \* Hold one request and its output.
vars == <<root, reverse, shape, previous, phase, joined, matched, result>> \* All state variables.
ListLeaf == root \in {"x", "y", "z"} \* A post sees a list of titles through its author.
Expected == root \in {"x", "y", "A"} \* A owns x and y. B owns only z.
Siblings == IF ~Expected THEN <<"z">> ELSE IF reverse THEN <<"y", "x">> ELSE <<"x", "y">> \* Either insertion order.
Leaf(id) == IF ListLeaf THEN id ELSE IF id = "z" THEN "B" ELSE "A" \* An inner object supplies the author's name instead.
DocId(id) == CASE id = "x" -> "doc-x" [] id = "y" -> "doc-y" [] OTHER -> "doc-z" \* IDs are strings, but none equals a title or name.
Wanted == IF ListLeaf THEN "x" ELSE "A" \* The outer predicate, not a child selection filter.
Score(id) == IF id = "x" THEN "score-1" ELSE "score-0" \* Distinct score tokens never match a stored title.
Shapes == {"wide", "ids", "alias", "shadow", "score", "absent", "invalid"} \* An ID or score can take the title's name.
Init == /\ root \in {"x", "y", "z", "A", "B"} /\ reverse \in BOOLEAN \* Cover both directions and both sides of the predicate.
        /\ shape = "wide" /\ previous = "start" /\ phase = "plan" \* Begin with a complete projection.
        /\ joined = <<>> /\ matched = FALSE /\ result = <<>> \* Nothing has yet been read.
Plan == /\ phase = "plan" \* Validate the public selection before adding internal keys.
        /\ phase' = IF shape = "invalid" /\ Fault # "validate" THEN "error" ELSE "join" \* Helpers do not waive validation.
        /\ UNCHANGED <<root, reverse, shape, previous, joined, matched, result>> \* No row data is needed for validation.
NeedRaw == CASE shape \in {"absent", "wide"} -> TRUE \* A filter-only join or an explicit selection supplies the field.
             [] shape = "alias" -> Fault # "alias" \* The alias alone is not a schema key.
             [] shape = "shadow" -> Fault # "shadow" \* An ID named title must not take the place of the title.
             [] shape = "score" -> Fault # "overwrite" \* A score belongs in the saved slot.
             [] OTHER -> Fault # (IF ListLeaf THEN "list" ELSE "object") \* Forward the root requirement through the selected hop.
Join == /\ phase = "join" \* Render each sibling independently.
        /\ joined' = [i \in DOMAIN Siblings |-> [id |-> Siblings[i], \* Preserve identity through the join.
                      raw |-> IF NeedRaw THEN Leaf(Siblings[i]) \* The predicate needs the unaliased stored value.
                              ELSE IF shape = "score" THEN Score(Siblings[i]) \* A faulty score writer overwrites the raw text.
                              ELSE IF shape = "shadow" THEN DocId(Siblings[i]) ELSE "missing", \* A faulty lookup reads the ID instead.
                      alias |-> IF shape = "alias" THEN Leaf(Siblings[i]) \* A renamed leaf still holds the leaf value.
                                ELSE IF shape = "score" THEN Score(Siblings[i]) \* Save the computed value independently.
                                ELSE IF shape = "shadow" THEN DocId(Siblings[i]) ELSE "missing"]] \* A document ID is distinct from the title.
        /\ phase' = "test" /\ UNCHANGED <<root, reverse, shape, previous, matched, result>> \* Only now can filtering start.
Test == /\ phase = "test" \* Compare the joined values, not the root post's own title.
        /\ matched' = (Fault = "all" \/ (\E i \in DOMAIN joined : joined[i].raw = Wanted /\ \* A single witness suffices.
                         (Fault # "first" \/ i = 1))) \* A later sibling may be the only witness.
        /\ phase' = "project" /\ UNCHANGED <<root, reverse, shape, previous, joined, result>> \* The test does not shrink the list.
ShowRaw == IF Fault = "leak" /\ previous = "wide" /\ shape = "ids" THEN TRUE \* A stale wide selection leaks a helper.
           ELSE shape = "wide" /\ ~(Fault = "strip" /\ previous = "ids") \* A stale narrow selection strips a requested field.
Project == /\ phase = "project" \* Apply only the current response shape.
           /\ LET rows == IF Fault = "trim" THEN SelectSeq(joined, LAMBDA r : r.raw = Wanted) ELSE joined \* Never push down the root test.
              IN result' = IF ~matched \/ (shape = "absent" /\ Fault # "expose") THEN <<>> ELSE \* A filter-only relation stays private.
                   [i \in DOMAIN rows |-> [id |-> rows[i].id, raw |-> IF ShowRaw THEN rows[i].raw ELSE "missing", \* Strip unrequested keys.
                                           alias |-> IF Fault = "cleanup" /\ shape = "shadow" THEN rows[i].raw \* Losing the saved ID reveals the text.
                                                     ELSE IF Fault = "dropAlias" THEN "missing" ELSE rows[i].alias]] \* Preserve the alias independently.
           /\ phase' = "done" /\ UNCHANGED <<root, reverse, shape, previous, joined, matched>> \* Make the result observable.
Change == /\ phase \in {"done", "error"} /\ shape' \in Shapes \ {shape} \* Switch in either direction, including after rejection.
          /\ previous' = shape /\ phase' = "plan" /\ UNCHANGED <<root, reverse>> \* Change the projection only.
          /\ joined' = <<>> /\ matched' = FALSE /\ result' = <<>> \* Start the next request with no stale values.
Next == Plan \/ Join \/ Test \/ Project \/ Change \* Advance by one request stage.
Spec == Init /\ [][Next]_vars \* Run all allowed requests.
Decided == phase \in {"project", "done"} \* Filtering has finished.
\* Asking for post IDs still finds both posts by the author of x.
ListMatch == Decided /\ ListLeaf /\ shape = "ids" => matched = Expected \* Titles survive narrow list joins.
\* Asking for an author's ID still lets a name comparison find A.
ObjectMatch == Decided /\ ~ListLeaf /\ shape = "ids" => matched = Expected \* Names survive narrow object joins.
\* Giving the scalar another output name does not change who qualifies.
AliasMatch == Decided /\ shape \in {"alias", "shadow", "score"} => matched = Expected \* Renaming or computing a field cannot replace the filter input.
\* The reader still gets y when the list starts with y and ends with x.
LaterWitness == Decided /\ reverse /\ shape = "wide" /\ root = "y" => matched \* The second post can qualify its sibling.
\* Both a hidden relation and a full selection admit only the right roots.
Controls == Decided /\ shape \in {"absent", "wide"} => matched = Expected \* Also reject the unrelated author and post.
\* A qualifying parent keeps all its children in the same order.
AllSiblings == phase = "done" /\ matched /\ shape # "absent" => \* The response preserves both identities and multiplicity.
               [i \in DOMAIN result |-> result[i].id] = Siblings \* Compare the full sequence, not just the count.
\* Values used only to filter must never show up under their internal names.
NoHelpers == phase = "done" /\ shape # "wide" => \A i \in DOMAIN result : result[i].raw = "missing" \* Narrowing hides helper fields.
\* A new request can always ask to see the scalar again.
SelectedKeys == phase = "done" => \A i \in DOMAIN result : \* The requested scalar survives widening or renaming.
                /\ (shape = "wide" => result[i].raw = Leaf(result[i].id)) \* Direct selection keeps the raw value.
\* A requested alias holds the stored value and otherwise stays absent.
AliasKeys == phase = "done" => \A i \in DOMAIN result : \* Aliases are selected independently of the helper.
             result[i].alias = (IF shape = "alias" THEN Leaf(result[i].id) \* A renamed title returns a title.
                                ELSE IF shape = "score" THEN Score(result[i].id) \* A score survives under the requested name.
                                ELSE IF shape = "shadow" THEN DocId(result[i].id) ELSE "missing") \* A renamed ID returns an ID.
\* Looking through an unrequested relation never adds it to the response.
PrivateJoin == phase = "done" /\ shape = "absent" => result = <<>> \* A hidden author cannot reach the public result.
\* Only the request naming an unknown field is rejected as invalid.
ChildValidation == phase # "plan" => (phase = "error") = (shape = "invalid") \* An unknown child predicate field still fails.
==== \* End of projection transitions.
