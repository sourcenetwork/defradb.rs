-------------------------- MODULE PgCascadeWalk --------------------------
\* Deleting one row may lead back to it, or two paths may reach the same child.
\* Keep a list of delete requests. Start with the user's request and add each
\* new table and selection once, even when paths form a cycle. A null key
\* and a key from outside the user's selection must never add work. A child
\* failure must reach the user. The transaction model covers only the
\* autocommit branch of handle_delete_with_cascade, not a caller's explicit
\* transaction. A new parent and child may commit after discovery.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `translate_delete`;
\* crates/database/pg-compat/src/handler/cascade.rs
\* `CascadePlan::schedule`, `cascade_children`, `handle_delete_with_cascade`, `delete_tree`.
EXTENDS Naturals, Sequences, FiniteSets  \* Count requests and look them up by position.
CONSTANT Mode  \* The configuration chooses the correct walk or one deliberate mistake.
VARIABLES plan, cursor, failed, result  \* Requests, next position, child failure and reply.
VARIABLES late, removed  \* Concurrent parent and child, and the parents this statement actually removed.
vars == <<plan, cursor, failed, result, late, removed>>  \* Together these describe the entire walk.
Edges == {"A", "B", "C", "D"}  \* A and B target the same table with different keys.
RootKeys == {"A", "B", "D", "null", "Outside"}  \* A self-reference, two branches, a missing key and an unselected row.
Selected == IF Mode = "Widen" THEN RootKeys ELSE RootKeys \ {"Outside"}  \* Apply the user's filter.
Keys(e) == CASE e = "A" -> Selected  \* Follow only the keys on matching parents.
             [] e = "B" -> {"A", "C"}  \* Discover C only by following a branch.
             [] e = "C" -> {"B"}  \* C leads back to B.
             [] e = "D" -> {"C"}  \* The other branch reaches the same child.
             [] OTHER -> {}  \* Neither a null key nor an unselected row leads anywhere.
Seen == {plan[i] : i \in DOMAIN plan}  \* Count each scheduled request only once.
Children(e) == IF Mode = "Null" THEN Keys(e) ELSE Keys(e) \ {"null"}  \* A missing key is not a text key.
Required(e) == IF Mode = "Collapse" THEN Children(e) \ {"B"} ELSE Children(e)  \* The broken test mistakes B for A.
Init == /\ plan = <<"A">> /\ cursor = 1  \* Inspect the user's delete first.
        /\ failed = FALSE /\ result = "walking"  \* No deletion has run and no reply has been sent.
        /\ late = {} /\ removed = {}  \* No concurrent commit or published deletion yet.
Add == /\ cursor <= Len(plan)  \* Only an existing request can lead to another.
       /\ Len(plan) < 5  \* Four distinct requests plus one possible duplicate suffice.
       /\ \E child \in Required(plan[cursor]):  \* Choose any child still considered distinct.
            /\ child \notin Seen \/ Mode = "Repeat"  \* Normally a second visit stops here.
            /\ plan' = IF Mode = "Reverse" THEN <<child>> \o plan ELSE Append(plan, child)  \* Put new work last, not first.
       /\ UNCHANGED <<cursor, failed, result, late, removed>>  \* Other children may still need adding.
Visit == /\ cursor <= Len(plan)  \* Finish a request that is still on the list.
         /\ Required(plan[cursor]) \subseteq Seen \/ Mode = "Skip"  \* Only the broken walk skips children.
         /\ cursor' = cursor + 1 /\ UNCHANGED <<plan, failed, result, late, removed>>  \* Keep the requests.
Reply == /\ cursor > Len(plan) /\ result = "walking"  \* Discovery is complete.
         /\ late' \in {{}, {"P2"}}  \* Another writer can commit P2 with child C2 after discovery.
         /\ failed' \in BOOLEAN  \* After the root succeeds, a child delete can fail.
         /\ result' = IF failed' /\ Mode # "Silent" THEN "error" ELSE "success"  \* Report that failure.
         /\ removed' = IF failed' /\ Mode # "Partial" THEN {}  \* Discard a failed statement.
                        ELSE IF Mode = "Fresh" THEN {"A"} \cup late'  \* Bug: root reads a new snapshot.
                        ELSE {"A"}  \* Only the original root can be deleted.
         /\ UNCHANGED <<plan, cursor>>  \* The walk is over.
Done == /\ result # "walking" /\ UNCHANGED vars  \* Only a finished walk may stop.
Next == Add \/ Visit \/ Reply \/ Done  \* Getting stuck before discovering C is an error.
\* A concurrently inserted parent has no planned child deletion and must survive.
INV_Snapshot == removed \cap late = {}
\* Autocommit discards the root on child failure. Explicit callers decide separately.
INV_AutocommitRollback == failed => removed = {}
\* A shared child or a cycle never schedules the same delete twice.
INV_Once == Cardinality(Seen) = Len(plan)
\* The user's original delete stays at the front of the list.
INV_Root == Head(plan) = "A"
\* When the walk finishes, all reachable keys have a request, including B.
INV_Keys == cursor > Len(plan) => Edges \subseteq Seen
\* No delete can be scheduled for a null reference or an unselected parent.
INV_Selected == Seen \subseteq Edges
\* A failed child delete cannot silently return the root's success.
INV_Reported == failed => result = "error"
=============================================================================
