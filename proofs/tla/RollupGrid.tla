------------------------- MODULE RollupGrid -------------------------
\* Rust: crates/database/db/src/downsample/plan.rs
\* `build_downsample_plan_with`
\* Rust: crates/database/db/src/downsample/parse.rs
\* `parse_positive_interval_nanos`
\* Rust: crates/database/db/src/downsample/aggregate.rs
\* `aggregate_samples_into_windows`
\* Samples of 2 and 7 arrive at 250 ms and 1750 ms. The source stores
\* one-second summaries. A 1500 ms target must not claim both readings
\* for its first window. A two-second target may safely combine them.
EXTENDS Naturals                                     \* compare parsed milliseconds
CONSTANT Mode                                        \* one broken rule per negative run
VARIABLES width, phase, allowed, rows                 \* the request, decision and published summaries
vars == <<width,phase,allowed,rows>>                   \* complete state of this plan
Init == /\ width \in {500,1000,1500,2000}             \* smaller, equal, split and whole widths
        /\ phase = "plan" /\ allowed = FALSE /\ rows = {} \* no publication during planning
Plan == /\ phase = "plan" /\ phase' = "write"         \* parse before checking alignment
        /\ allowed' = CASE Mode = "Short" -> 1000 % width = 0 \/ width = 2000 \* wrong direction admits a half
                        [] Mode = "Remainder" -> width >= 1000 \* size alone admits a split
                        [] Mode = "Equal" -> width = 2000 \* equal widths must also work
                        [] Mode = "Units" -> width = 1000 \* comparing spellings loses whole multiples
                        [] OTHER -> width % 1000 = 0  \* require exact divisibility
        /\ UNCHANGED <<width,rows>>                   \* no target rows until acceptance
Children == {<<0,1000,1,2>>,<<1000,2000,1,7>>}         \* start, end, count and sum
Write == /\ phase = "write" /\ Mode # "Stop"         \* finish invalid plans too
         /\ rows' = CASE ~allowed /\ Mode # "Publish" -> {} \* invalid plans publish nothing
                      [] width = 1000 -> Children     \* an equal grid preserves both buckets
                      [] OTHER -> {<<0,width,2,IF Mode = "Drop" THEN 2 ELSE 9>>} \* both valid children contribute
         /\ phase' = "done" /\ UNCHANGED <<width,allowed>> \* the decision cannot change at publication
Next == Plan \/ Write                                 \* validate, then publish
\* Each request can finish, and only whole children appear in accepted results.
INV_Grid == /\ (phase # "done" => ENABLED Next)          \* no stalled decision
            /\ (phase = "done" =>                     \* verify both accepted and refused requests
                 /\ allowed = (width \in {1000,2000}) \* only complete child intervals fit
                 /\ rows = (CASE width = 1000 -> Children \* same width, no mixing
                              [] width = 2000 -> {<<0,2000,2,9>>} \* count two and sum nine
                              [] OTHER -> {}))        \* refuse instead of inventing a split
Spec == Init /\ [][Next]_vars                       \* Check the plan even if a step is delayed.
================================================================================
