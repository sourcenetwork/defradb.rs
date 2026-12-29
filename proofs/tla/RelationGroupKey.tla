\* Two authors named Sam wrote three books. Two more books have no author.
\* Asking for the authors' names must still produce three groups: one per
\* Sam and one for the unlinked books. If the author stores the link, the
\* query must look up the author's ID even when only book titles are shown.
\* This checks the field values fed to grouping, not their byte encoding.
\* Rust: crates/engine/query/src/mapper/types.rs resolved_fields, secondary_group_relations, needs_group_join
\* Rust: crates/engine/query/src/runner/query/select.rs execute_select_attempt
\* Rust: crates/engine/query/src/runner/explain/select.rs explain_select
\* Rust: crates/engine/query/src/runner/explain/execute.rs execute_validated_select_with_metrics
\* Rust: crates/engine/query/src/runner/plan.rs build_mapping, build_plan
\* Rust: crates/engine/query/src/planner/builder/scan_setup.rs build_scan_setup
\* Rust: crates/engine/query/src/planner/joins/secondary_id.rs apply_secondary_id_joins
\* Rust: crates/engine/query/src/planner/builder/groupby.rs apply_groupby_ordering_limit
---- MODULE RelationGroupKey ---- \* Model both ordinary constructors.
CONSTANT Fault \* Each red run breaks one decision.
VARIABLES input, phase, planner, loaded, keys, shown \* From routing through rendering.
vars == <<input, phase, planner, loaded, keys, shown>> \* All changing state.
Books == {"a1", "a2", "b1", "free", "free2"} \* Two authors and two unlinked books.
Id(b) == CASE b \in {"free", "free2"} -> "null" [] b = "b1" -> "B" [] OTHER -> "A" \* The actual link.
Genre(b) == IF b = "a2" THEN "fiction" ELSE "history" \* Split one author's books.
Projection == input.projection \* Only the fields selected at group level.
Nested == Projection \in {"name", "alias", "name+id", "members"} \* A relation object or GROUP.
Reverse == input.side = "reverse" \* The other document stores the link.
Named == input.field = "author" \* The relation spelling rather than its ID.
Object(b) == IF Id(b) = "null" THEN "null" ELSE \* What a wrong key would read.
             CASE Projection \in {"name", "alias"} -> "Sam" \* Both authors have the same name.
               [] Projection = "name+id" -> Id(b) \* Rendering the ID hides the defect.
               [] OTHER -> "null" \* An unselected object cannot identify an author.
Output == CASE Projection = "id" -> {"_authorID"} \* An explicitly selected ID is visible.
               [] Projection = "alias" -> {"writer", "members"} \* Aliases replace the original labels.
               [] Projection \in {"name", "name+id"} -> {"author", "GROUP"} \* Return an author, even a null one.
               [] Projection = "members" -> {"GROUP"} \* Hide both relation and key.
               [] OTHER -> {Projection} \* Genre or count alone.
Init == /\ input \in [entry : {"read", "explain", "execute"}, side : {"stored", "reverse"}, \* Three routes.
                       field : {"author", "_authorID", "published"}, multi : BOOLEAN, \* Include the invalid array.
                       projection : {"name", "alias", "name+id", "members", "id", "genre", "count"}] \* Vary output.
        /\ (Projection = "genre" => input.multi) \* Genre can only be selected when grouped.
        /\ phase = "route" /\ planner = FALSE /\ loaded = FALSE /\ keys = <<>> /\ shown = "" \* Nothing read yet.
Route == /\ phase = "route" \* A reverse group with no selection still needs a planner.
         /\ LET secondary == Reverse /\ Fault # input.field \* Missing one spelling defeats discovery.
                reverseKey == secondary /\ Fault # input.entry \* Each route needs its own hidden-key check.
             IN planner' = (Nested \/ Projection = "count" \/ reverseKey \/ \* Some outputs already need joins.
                            (Reverse /\ Projection = "id") \/ Fault = "allJoins") \* Don't route every scalar to a join.
         /\ phase' = IF (input.field = "published" /\ Fault # "array") \/ (Named /\ Fault = "rejectOne") \* Check arity.
                      THEN "error" ELSE "scan" \* Only array relations are invalid.
         /\ UNCHANGED <<input, loaded, keys, shown>> \* No data is read during routing.
Scan == /\ phase = "scan" \* Supply the physical ID without adding it to the selection.
        /\ LET full == planner /\ (Nested \/ Named \/ (Reverse /\ Fault # "secondaryScan")) \* Schema indices.
               sparse == IF planner THEN Fault # "sparse" ELSE ~Named \/ Fault # "mapping" \* Hidden slot.
               joined == Projection \in {"id", "name", "alias", "name+id"} \/ Fault # "join" \* Reuse or add a join.
           IN loaded' = IF Reverse THEN full /\ joined ELSE full \/ Projection = "id" \/ sparse \* ID available.
        /\ phase' = "group" /\ UNCHANGED <<input, planner, keys, shown>> \* Group after lookup.
Group == /\ phase = "group" \* Each constructor chooses an input field.
         /\ LET wrong == Named /\ Fault = (IF planner THEN "planner" ELSE "simple") \* Read the object by mistake.
                value(b) == CASE wrong -> Object(b) \* Group by a rendered name instead of the ID.
                              [] ~loaded -> "missing" \* No slot was supplied.
                              [] Fault = "split" -> b \* Wrongly split one author's books by their own IDs.
                              [] Fault = "orphan" /\ Id(b) = "null" -> b \* Wrongly split the null group.
                              [] Fault = "mergeNull" /\ Id(b) = "null" -> "A" \* Confuse a missing author with a linked one.
                              [] OTHER -> Id(b) \* Use the actual relation ID, including null.
                scalar(b) == IF input.multi /\ Fault # "genre" THEN Genre(b) ELSE "" \* Retain other key components.
             IN keys' = [b \in Books |-> <<value(b), scalar(b)>>] \* Build the selected tuple.
         /\ shown' = CASE Fault = "leak" -> Output \cup {"_authorID"} \* Expose a formerly hidden key.
                       [] Fault = "alias" /\ Projection = "alias" -> {"author", "GROUP"} \* Discard aliases.
                       [] Fault = "hide" -> Output \ {"_authorID"} \* Strip even explicitly requested IDs.
                       [] OTHER -> Output \* Keep requested output keys.
         /\ phase' = "done" /\ UNCHANGED <<input, planner, loaded>> \* Emit representatives.
Next == Route \/ Scan \/ Group \/ (phase \in {"done", "error"} /\ UNCHANGED vars) \* Terminal states rest.
Spec == Init /\ [][Next]_vars \* Follow these steps from any input.
RejectMany == phase # "route" => (phase = "error") = (input.field = "published") \* No list keys.
Lookup == (phase = "scan" /\ Reverse) => planner \* Every reverse request needs a join-capable plan.
Simple == (phase = "scan" /\ ~Reverse /\ Projection \in {"id", "genre"}) => ~planner \* Stored scalar reads stay simple.
Available == phase = "group" => loaded \* A missing slot is not a null ID.
Partition == phase = "done" => \A a,b \in Books : \* Compare every pair of books, including the orphan.
               (keys[a] = keys[b]) = (Id(a) = Id(b) /\ (~input.multi \/ Genre(a) = Genre(b))) \* Exact membership.
Together == phase = "done" /\ ~input.multi => keys["a1"] = keys["a2"] \* Keep books by one author together.
Orphans == phase = "done" => keys["free"] = keys["free2"] /\ keys["free"] # keys["a1"] \* One distinct null group.
Multipart == phase = "done" /\ input.multi => keys["a1"] # keys["a2"] \* A second field can split one author.
Selection == phase = "done" => shown = Output \* An internal ID is not a requested output.
==== \* End of relation grouping.
