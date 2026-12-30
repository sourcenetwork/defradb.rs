-------------------------- MODULE WindowHistory --------------------------
\* Rust: crates/database/db/src/downsample/execute.rs process_source_doc_for_plan, write
\* A target has closed the bucket ending at second 10. After a restart it
\* sees the same source, or a recreated source with an identical genesis.
\* A later bucket contains 80, possibly followed by 7 before the refresh.
\* The refresh must never skip the new source's first samples, reopen a
\* closed bucket, or count a previously published sample twice.
EXTENDS Naturals, Sequences                   \* Heights and ordered sample lists.
CONSTANT Mode                                \* One bad decision in each negative control.
VARIABLES old, source, pair, owner, height, total, count, writes, phase \* Persistent target and the refresh step.
vars == <<old,source,pair,owner,height,total,count,writes,phase>> \* One public series throughout.
Init == /\ old \in {2,6} /\ source \in {1,2} /\ pair \in BOOLEAN \* One retained or replaced history, either bucket size.
        /\ owner \in {0,1} /\ height = old /\ total = old+10 \* Zero models an old target without owner metadata.
        /\ count = 1 /\ writes = 0 /\ phase = "read" \* No new publication yet.
First == IF source=1 THEN old+1 ELSE 2        \* In a replacement, height one repeats the old genesis.
Tip == IF pair THEN First+1 ELSE First        \* The last commit in the later bucket.
Start == IF owner=source \/ Mode="Reuse" THEN height ELSE 0 \* Heights are local to the source.
Samples == (IF Start < First THEN <<80>> ELSE <<>>) \o \* Read the first eligible sample.
           (IF pair /\ Start < Tip THEN <<7>> ELSE <<>>) \* Keep its sibling in the same window too.
Refresh == /\ phase \in {"read","reopen"}      \* Read the persistent cursor on both attempts.
           /\ LET publish == Samples # <<>> /\ (Mode # "Guard" \/ height < Tip) \* The writer must not restore the old height guard.
                  duplicate == phase="reopen" /\ Mode="Repeat" \* Negative control for rewriting an identical window.
              IN /\ height' = IF publish THEN Tip ELSE height \* Use the new source's position.
                 /\ total' = IF publish THEN (IF Samples[1]=80 THEN 80 ELSE 0) + (IF pair THEN 7 ELSE 0) ELSE total \* Sum only the fetched values.
                 /\ count' = IF publish THEN Len(Samples) ELSE count \* Count every eligible sample once.
                 /\ owner' = IF publish /\ Mode # "Forget" THEN source ELSE owner \* Commit the owner with the window.
                 /\ writes' = writes + (IF publish \/ duplicate THEN 1 ELSE 0) + (IF Mode="Genesis" /\ Start=0 THEN 1 ELSE 0) \* Never publish the old prefix.
           /\ phase' = IF phase="read" THEN "reopen" ELSE "done" \* Reopen once and refresh from stored state.
           /\ UNCHANGED <<old,source,pair>>    \* The same input is present on reopen.
Next == Refresh                               \* No hidden progress after the second attempt.
INV_History == phase # "read" =>              \* Compare to the whole expected bucket, not just the read suffix.
               /\ total = (IF pair THEN 87 ELSE 80) /\ count = (IF pair THEN 2 ELSE 1) \* Exact values.
               /\ height=Tip /\ owner=source /\ writes=1 \* One publication, durable progress.
Spec == Init /\ [][Next]_vars                 \* Stuttering after completion changes nothing.
=============================================================================
