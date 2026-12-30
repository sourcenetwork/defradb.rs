------------------------- MODULE LogicalPostFilter -------------------------
\* A caller filters authors on a post title, even when selecting only post IDs.
\* The planner must never lose a one-hop predicate under NOT, AND or OR,
\* negate individual posts, shadow a stored title with an alias, discard a
\* nonmatching sibling, or expose a title the caller did not select.
\* Rust: crates/engine/query/src/planner/joins/selection_join.rs apply_selection_relation_join
\* Rust: crates/engine/query/src/planner/joins/child_mapping.rs retain_root_filter_inputs
\* A owns x and y. B owns z. Users request no posts, only their IDs,
\* or both ID and title. The root tests for x under NOT, AND or OR.
\* Evaluate on the complete list, then discard any unrequested title.
EXTENDS Naturals \* Number the possible child projections.
CONSTANT Mode                                      \* a single planner or projection mistake
VARIABLES op, width, phase, seen, users, output \* Predicate, projection, step and query results.
vars == <<op,width,phase,seen,users,output>> \* Track private matches separately from output.
Init == /\ op \in {"not","and","or"} /\ width \in 0..3 \* absent, ID, full, ID named title
        /\ phase="join" /\ seen={} /\ users={} /\ output={} \* Start without matching or displayed users.
Join == /\ phase="join" /\ phase'="match" \* Join the complete child input for each parent.
        /\ seen' = IF (width=1 /\ (Mode=op \/ Mode="DeepOnly")) \/ (width=3 /\ Mode="Shadow") THEN {} ELSE {"A"} \* A has x
        /\ UNCHANGED <<op,width,users,output>> \* The join does not yet emit rows.
Match == /\ phase="match" /\ phase'="project" \* Decide membership using the complete relation.
         /\ users' = IF op#"not" THEN seen ELSE IF Mode="PerPost" THEN {"A","B"} \* Negating each child would incorrectly admit A.
                     ELSE {"A","B"} \ seen          \* complement parents, not child rows
         /\ UNCHANGED <<op,width,seen,output>> \* Keep hidden inputs until rendering.
Ids == IF op="not" THEN {"z"} ELSE {"x","y"}         \* IDs of every child of the matching parent
Project == /\ phase="project" /\ phase'="done" \* Render only the requested fields.
           /\ output' = IF width=0 THEN {} ELSE \* An omitted list has no keys.
                        (IF Mode="Push" /\ op#"not" THEN {"x"} ELSE Ids) \* preserve nonmatching siblings
                        \cup (IF width=2 \/ Mode="Leak" THEN {"title"} ELSE IF width=3 THEN {"alias"} ELSE {}) \* An aliased ID is not the private title.
           /\ UNCHANGED <<op,width,seen,users>> \* Projection cannot change the parent set.
Next == Join \/ Match \/ Project \* Join, decide, then render.
\* Filtering chooses the same parents for every projection, and rendering returns only requested keys.
INV_Leaves == /\ (phase="done" => users=IF op="not" THEN {"B"} ELSE {"A"}) \* stable parent set
              /\ (phase="done" => output=CASE width=0 -> {} [] width=1 -> Ids [] width=3 -> Ids \cup {"alias"} [] OTHER -> Ids \cup {"title"}) \* exact keys
Spec == Init /\ [][Next]_vars \* A completed selection stays finished.
================================================================================
