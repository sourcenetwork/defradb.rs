-------------------------- MODULE ExactSumPrecision --------------------------
EXTENDS Naturals, Sequences  \* Use counting numbers and ordered lists.

(***************************************************************************
 An outer SUM already reads one key from its first GROUP array. Model one
 projected scalar for that key and at most one inline SUM overwriting it;
 all modeled inline targets resolve to physical scan fields. The domain
 includes empty groupBy clauses, nested selections and scalars aliased to
 either GROUP or kids, and independently typed sibling and shadowing fields.
 This does not model name validation, arbitrary aggregate shapes, or IEEE
 arithmetic. Two representable whole inputs, 2^53 and 1, have the same JSON
 spelling in both modes but distinguish their sums (round-to-nearest-even).

 Renderer: crates/engine/query/src/planner/builder/groupby.rs
 Planner::apply_groupby_ordering_limit installs the first present clause,
 even when empty; crates/engine/query/src/plan/groupby/rendering.rs
 GroupByNode::build_group_array dispatches on the installed fields and the
 literal render key. GroupByNode::build_subgrouped_array and
 GroupByNode::build_nested_group_array write inline aggregates over projected
 fields; GroupByNode::compute_inline_aggregate reads the physical index.

 Classifier and consumer: crates/engine/query/src/plan/aggregate/sum.rs
 target_stores_floats_in traces the source, and SumTotal::offer_as selects
 arithmetic even for whole floats rendered as integers. The flag and the
 first GROUP array are passed to the SUM by
 crates/engine/query/src/planner/aggregates.rs Planner::add_aggregate_nodes.
 ***************************************************************************)
CONSTANT Variant  \* Select the normal planner or one planted mistake.
VARIABLES query, phase, rendered, mode, answer  \* Track the query, its progress and result.
vars == <<query, phase, rendered, mode, answer>>  \* Put all saved state in one list.

Fields == {"age", "value"}  \* One integer field and one float field are enough.
Clauses == {"absent", "empty", "nonempty"}  \* A present clause can list no fields.
Nested == {"none", "groupAsGROUP", "groupAsKids", "scalarAsGROUP", "scalarAsKids"}  \* The write can use either key.
OutputKeys == {"SUM", "Subtotal"}  \* Test the default key and an alias.
Queries == [projection : Fields, siblingProjection : Fields, nested : Nested,  \* Pick the visible and sibling writes.
            firstClause : Clauses, secondClause : Clauses, lastClause : Clauses,  \* Pick which siblings have clauses.
            physical : Fields, targetAlias : Fields, key : OutputKeys, output : OutputKeys]  \* Pick read and write names.
Mode(field) == IF field = "value" THEN "Float" ELSE "Int"  \* Read the field's declared type.
OtherField(field) == IF field = "value" THEN "age" ELSE "value"  \* Give a sibling the opposite type.

Definition(clause, physical, targetAlias, output) ==  \* Describe one sibling's aggregate.
    [clause |-> clause, physical |-> physical, targetAlias |-> targetAlias,  \* Save both names for its source.
     output |-> output]  \* Record the key where it would write its result.

Groups(q) == <<Definition(q.firstClause, q.physical, q.targetAlias, q.output),  \* Try the first sibling in query order.
               Definition(q.secondClause, q.physical, q.targetAlias, q.output),  \* The second may write the same key.
               Definition(q.lastClause, OtherField(q.physical), q.targetAlias, q.output)>>  \* The last has the opposite type.

NoDefinition == Definition("absent", "age", "age", "SUM")  \* No sibling has a clause to install.
RenderKeys(q) ==  \* Find every key written by the first alias.
    {q.key} \cup  \* The projected field always writes the key we later read.
        (CASE q.nested \in {"groupAsGROUP", "scalarAsGROUP"} -> {"GROUP"}  \* Either producer can write GROUP.
           [] q.nested \in {"groupAsKids", "scalarAsKids"} -> {"kids"}  \* An alias writes its new name instead.
           [] OTHER -> {})  \* With no extra selection there is no extra key.

RECURSIVE Install(_)  \* Look through the ordered siblings one at a time.
Install(groups) ==
    IF Len(groups) = 0 THEN NoDefinition  \* Stop if we run out of siblings.
    ELSE IF Head(groups).clause /= "absent" THEN Head(groups)  \* Even an empty clause wins.
    ELSE Install(Tail(groups))  \* Only a missing clause lets us look further.

\* Materialize the read key: the first alias projects it, then an active
\* inline write (if any) replaces it. Attach the field that supplied it.
Render(q) ==
    LET installed == Install(Groups(q))  \* Find the first written clause.
        projected == [producer |-> "projection", field |-> q.projection, key |-> q.key]  \* Write the projected field first.
        computed == [producer |-> "inline", field |-> installed.physical, key |-> installed.output]  \* Prepare the inline result.
        writes == IF /\ installed.clause /= "absent"  \* There must be a clause to compute the result.
                     /\ (installed.clause = "nonempty" \/ "GROUP" \in RenderKeys(q))  \* An empty clause needs the literal trigger key.
                  THEN <<projected, computed>> ELSE <<projected>>  \* The inline result writes second, if it writes at all.
        visible == SelectSeq(writes, LAMBDA w: w.key = q.key)  \* Ignore writes to other keys.
    IN visible[Len(visible)]  \* The last write to the consumed key is the visible one.

FirstClause(gs) ==  \* Predict which sibling supplies the installed clause.
    LET eligible == {i \in 1..Len(gs) :  \* Look at the siblings by their positions.
        IF Variant = "SkipEmptyClause" THEN gs[i].clause = "nonempty"  \* Bug: skip a present-but-empty clause.
        ELSE gs[i].clause /= "absent"}  \* Correctly accept every present clause.
    IN IF eligible = {} THEN NoDefinition  \* No match means no clause.
       ELSE gs[CHOOSE i \in eligible : \A j \in eligible : i <= j]  \* Otherwise choose the earliest match.

Classify(q) ==  \* Predict the type before the outer SUM reads the rendered values.
    LET selected == FirstClause(Groups(q))  \* Use the earliest eligible clause.
        nested == IF Variant = "UseSelectionName"  \* Bug: look at the selection's original name.
                  THEN q.nested \in {"groupAsGROUP", "groupAsKids"}  \* That misses scalars and ignores aliases.
                  ELSE q.nested \in {"groupAsGROUP", "scalarAsGROUP"}  \* The literal output key triggers the write.
        overwrites == /\ selected.clause /= "absent"  \* The clause must exist.
                      /\ (selected.clause = "nonempty" \/ nested)  \* Its fields or the nested path make it active.
                      /\ selected.output = q.key  \* Its output must be the key we consume.
        projected == IF Variant = "UseSiblingAlias" THEN q.siblingProjection ELSE q.projection  \* Bug: look at a sibling's projected type.
        scanned == IF Variant = "UseTargetAlias" THEN selected.targetAlias ELSE selected.physical  \* Bug: use an alias instead of the scanned field.
    IN IF Variant = "UseNumberSpelling" THEN "Int"  \* Bug: whole JSON numbers do not tell us the arithmetic.
       ELSE IF overwrites /\ Variant /= "IgnoreOverwrite" THEN Mode(scanned)  \* The inline writer supplies the type.
       ELSE Mode(projected)  \* Without the matching overwrite, the projected field supplies it.

\* Only the two whole operands 2^53 and 1, in that order. Represent the
\* result by its offset from 2^53, beyond TLC's machine-integer range.
WholeSum(arithmetic) == IF arithmetic = "Int" THEN 1 ELSE 0

\* Start with a query but no rendered field, chosen arithmetic or answer.
Init == /\ query \in Queries  \* Pick any query in this small model.
        /\ phase = 0  \* Rendering has not started.
        /\ rendered = [producer |-> "unset", field |-> "age", key |-> query.key]  \* Reserve the consumed key.
        /\ mode = "unset"  \* The planner's choice has not been recorded.
        /\ answer = 0  \* No number has been added.

\* Render the field the outer SUM will read.
Materialize == /\ phase = 0  \* Do this only at the beginning.
               /\ phase' = 1  \* The rendered value is now available.
               /\ rendered' = Render(query)  \* Save the visible writer and its field.
               /\ UNCHANGED <<query, mode, answer>>  \* Do not change the query or sum anything yet.

\* Use the planner's type choice to do the two additions.
Sum == /\ phase = 1  \* Wait for the consumed field.
       /\ phase' = 2  \* This completes the SUM.
       /\ mode' = Classify(query)  \* Record the planner's choice from the query.
       /\ answer' = WholeSum(mode')  \* Add using that choice.
       /\ UNCHANGED <<query, rendered>>  \* Leave the inputs as they were.

Spec == Init /\ [][Materialize \/ Sum]_vars  \* Start, then take those steps or wait.

\* Promise: the completed SUM uses the type of the field that actually
\* wrote the consumed key, and its answer reflects that arithmetic.
INV_RenderedProducerPrecision ==
    phase = 2 => /\ mode = Mode(rendered.field)  \* The type comes from the visible writer.
                 /\ answer = WholeSum(Mode(rendered.field))  \* The answer agrees with that type.
=============================================================================
