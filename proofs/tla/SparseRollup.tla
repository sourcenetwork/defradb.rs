------------------------- MODULE SparseRollup -------------------------
\* Rust: crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_rollup_source_samples
\* Rust: crates/database/db/src/downsample/execute.rs process_source_doc_for_plan
\* A meter has a reading of 5 in second zero. The next one, 9, can
\* land in second one, two or three. Publish only complete nonempty
\* two-second parents, in order. Refresh again to check for duplicates.
EXTENDS Naturals, Sequences                                \* times and chronological output
CONSTANT Mode                                             \* one broken guard per negative run
VARIABLES childEnd, phase, history, height                 \* next reading and durable state
vars == <<childEnd,phase,history,height>>                    \* one series per execution
First == <<0,2,1,5>>                                      \* boundaries, count and sum for the sparse first parent
Last == <<2,4,1,9>>                                       \* the later bucket has its own data
Full == <<0,2,2,14>>                                      \* adjacent children form one dense parent
Init == /\ childEnd \in {2,3,4} /\ phase = "partial"      \* the last child can be delayed
        /\ history = <<>> /\ height = 0                   \* no progress before any child is read
Partial == /\ phase = "partial" /\ phase' = "refresh"     \* only the first child has arrived
           /\ history' = IF Mode = "Clock" THEN <<First>> ELSE <<>> \* elapsed time is not proof
           /\ height' = IF Mode = "Early" THEN 1 ELSE 0   \* do not skip pending work
           /\ UNCHANGED childEnd                          \* the second sample stays the same
Refresh == /\ phase = "refresh" /\ phase' = "again"       \* both child rows now exist
           /\ LET through == IF Mode = "Local" /\ childEnd > 2 THEN 1 ELSE childEnd \* progress crosses a gap
                  a == IF childEnd = 2 \/ Mode = "Mix" THEN Full ELSE First \* bucket by start, not progress
                  head == IF through >= 2 THEN <<a>> ELSE <<>> \* do not lose the earlier window
                  tail == IF childEnd = 4 \/ (Mode = "Open" /\ childEnd = 3) \* the broken guard accepts a partial tail
                          THEN <<Last>> ELSE <<>>         \* never invent a tail when both readings belong to the first parent
              IN history' = IF Mode = "Order" THEN tail \o head ELSE head \o tail \* persist in time order
           /\ height' = IF childEnd = 3 /\ Mode # "Cursor" THEN 1 ELSE 2 \* only completed heights count
           /\ UNCHANGED childEnd                          \* no further arrivals
Again == /\ phase = "again" /\ Mode # "Stall"             \* reread any still-pending child
         /\ history' = IF Mode = "Repeat" THEN history \o history ELSE history \* no new complete parent
         /\ phase' = "done" /\ UNCHANGED <<height,childEnd>> \* progress is stable
Next == Partial \/ Refresh \/ Again                         \* three observations
Expected == CASE childEnd = 2 -> <<Full>>                   \* both children fit together
              [] childEnd = 3 -> <<First>>                \* second parent still open
              [] OTHER -> <<First,Last>>                  \* both sparse parents close
\* Every refresh can finish, writes exactly the closed parents and saves only their heights.
INV_Windows == /\ (phase # "done" => ENABLED Next)         \* always reach the repeat check
               /\ (phase = "refresh" => history = <<>> /\ height = 0) \* cannot prematurely close
               /\ (phase \in {"again","done"} =>           \* first and repeated result agree
                     /\ history = Expected                 \* no stray data or lost bucket
                     /\ height = (IF childEnd = 3 THEN 1 ELSE 2)) \* the incomplete child remains available
Spec == Init /\ [][Next]_vars                             \* start with no rows and follow the refresh steps
================================================================================
