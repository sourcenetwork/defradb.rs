------------------------- MODULE SubgroupTargets -------------------------
\* A reader asks for several subtotals over the same nested group.
\* Each target must use its own filter at every depth. It must never count hidden rows,
\* change the group's member list or remove rows needed by a sibling subtotal.
\* Rust: crates/engine/query/src/planner/builder/groupby.rs
\* `apply_groupby_ordering_limit`
\* Rust: crates/engine/query/src/plan/groupby/rendering.rs
\* `compute_inline_aggregate`
\* Two visible ages share every grouping key. A hidden 50 must enter no
\* subtotal. Run each target at each depth and in both sibling orders.
EXTENDS Naturals, Sequences                   \* Committed rows and requested aliases.
CONSTANT Mode                                \* One deviation per negative run.
VARIABLES level, order, slot, row, sums, members, phase \* One subgroup and all of its independent results.
vars == <<level,order,slot,row,sums,members,phase>> \* Track each scan and the original member list.
Ages == <<10,30,50>>                         \* Third row is hidden.
Keys == {"older","younger","all","none"}        \* Four aliases over the same source field.
Init == /\ level \in {2,3}                     \* Both nested definitions are exercised.
        /\ order \in {<<"older","all","younger","none">>,<<"none","younger","all","older">>} \* Reversing the aliases must not change the totals.
        /\ slot=1 /\ row=1 /\ phase="scan"    \* Begin with the first target's first member.
        /\ sums=[k \in Keys |-> 0] /\ members={1,2} \* Nothing accumulated, both visible members present.
Key == order[slot]                            \* Current output name.
Matches == CASE Key="older" -> Ages[row]>20 [] Key="younger" -> Ages[row]<20 \* Complementary conditions.
            [] Key="none" -> Ages[row]>40 [] OTHER -> TRUE \* Empty and unfiltered controls.
Take == /\ (row \in members \/ Mode="Hidden")    \* Observe document visibility first.
        /\ (Matches \/ (level=2 /\ Mode="Second") \/ (level=3 /\ Mode="Third")) \* Either missing planner field loses that target filter.
Step == /\ phase="scan"                        \* Visit one member, advancing to the next sibling at the end.
        /\ sums'=[sums EXCEPT ![Key]=@ + (IF Take THEN Ages[row] ELSE 0)] \* Only this alias receives the value.
        /\ members'=IF Mode="Leak" /\ ~Matches THEN members \ {row} ELSE members \* Reading a target must not consume shared members.
        /\ row'=IF row=3 THEN 1 ELSE row+1    \* Restart each scan from its own first row.
        /\ slot'=IF row=3 THEN slot+1 ELSE slot \* Advance after all members.
        /\ phase'=IF row=3 /\ slot=4 THEN "done" ELSE "scan" \* All four aliases have finished.
        /\ UNCHANGED <<level,order>>           \* One rendering plan per run.
Next == Step                                  \* No additional mutations after rendering.
\* Every visible row must stay available to all four aliases, whatever their order or depth.
INV_Targets == /\ members={1,2}                 \* The selected member list is unchanged.
               /\ (phase="done" =>             \* Check each alias independently of order and depth.
                   /\ sums["older"]=30 /\ sums["younger"]=10 \* Neither condition leaks into its sibling.
                   /\ sums["all"]=40 /\ sums["none"]=0) \* Hidden rows and empty results remain distinct.
Spec == Init /\ [][Next]_vars                  \* Stuttering leaves the observation intact.
=============================================================================
