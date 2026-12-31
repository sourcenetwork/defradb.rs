------------------------- MODULE ViewScalarResult -------------------------
\* A numeric reading may reach a text view only after conversion. An old
\* integer view also sees new text after a source migration. A failed refresh
\* cannot replace the previous rows; nullable null remains valid.
\* Rust: crates/engine/query/src/planner/view_builder.rs build_view_plan
\* Rust: crates/engine/query/src/plan/view.rs
\* `new`, `next`, `check_scalar`
\* Rust: crates/engine/query/src/plan/lens_node.rs lens_doc_to_doc
CONSTANT Mode                                                       \* choose one missing safeguard
VARIABLES phase, cached, kind, input, lens, projected, accepted, saved \* declaration, result and publication
vars == <<phase,cached,kind,input,lens,projected,accepted,saved>>    \* one projected scalar
Init == /\ phase="source" /\ cached \in BOOLEAN                      \* live read or replacement cache
        /\ kind \in {"Int","String"} /\ input \in {"Int","String","null"} \* old and migrated shapes
        /\ lens \in BOOLEAN /\ projected="none"                     \* conversion is optional
        /\ accepted=FALSE /\ saved="old"                            \* previously published rows
Expected == IF lens THEN "String" ELSE input                        \* a text-producing lens
Project == /\ phase="source" /\ phase'="validate"                    \* materialize the post-lens field
           /\ projected'=(IF Mode="Alias" /\ ~cached /\ ~lens THEN "String" \* a reader's label supplies unrelated text
                          ELSE IF Mode="IgnoreLens" THEN input ELSE Expected) \* otherwise read the value the lens produced
           /\ UNCHANGED <<cached,kind,input,lens,accepted,saved>>      \* nothing published yet
Checked == IF Mode="BeforeLens" THEN input ELSE projected            \* validate the actual projection
Valid == Checked=kind \/ (Checked="null" /\ Mode#"DenyNull")        \* nullable and matching fields
Allow == Valid \/ (cached /\ Mode="Cache") \/ (~cached /\ Mode="Live") \* same contract for both destinations
         \/ (kind="Int" /\ Mode="Migration")                        \* source changes do not waive the check
Publish == /\ phase="validate" /\ phase'="done"                     \* decide on this row
           /\ accepted'=Allow                                       \* reject an incompatible result
           /\ saved'=(IF cached /\ (Allow \/ Mode="Overwrite") THEN projected ELSE saved) \* no partial refresh
           /\ UNCHANGED <<cached,kind,input,lens,projected>>          \* return exactly what passed validation
Next == Project \/ Publish                                          \* consume source before publishing
Fits == Expected=kind \/ Expected="null"                             \* independent oracle
\* Only compatible projected values reach callers or replace cached rows.
INV_Shape == phase="done" =>                                       \* inspect the outcome, including errors
  /\ accepted=Fits /\ (accepted => projected=Expected)               \* a read never advertises a different type
  /\ saved=(IF cached /\ Fits THEN Expected ELSE "old")              \* preserve old cache on error
Spec == Init /\ [][Next]_vars \* Both successful reads and refusals are terminal.
================================================================================
