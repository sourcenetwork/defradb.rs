------------------------- MODULE WindowHeightPrefix -------------------------
\* Rust: crates/database/db/src/downsample/aggregate.rs aggregate_samples_into_windows, build_raw_source_samples
\* Rust: crates/database/db/src/downsample/parse.rs group_commit_values_by_height
\* Rust: crates/database/db/src/downsample/execute.rs process_source_doc_for_plan
\* The first reading belongs to bucket zero or one. The next can land in
\* either bucket. A height cursor cannot cross an earlier pending sample.
\* Check all samples before publishing, even when the second window is open.
EXTENDS Naturals, Sequences                               \* two commits, one stable series
CONSTANT Mode                                            \* isolate each faulty decision
VARIABLES first, second, cutoff, phase, cursor, history, refused \* source and persisted output
vars == <<first,second,cutoff,phase,cursor,history,refused>> \* full refresh state
Init == /\ first \in 0..1 /\ second \in 0..1              \* increasing, equal or reversed buckets
        /\ cutoff \in {1,2} /\ phase = "initial"         \* staggered or both already complete
        /\ cursor = 0 /\ history = <<>> /\ refused = FALSE \* no previously saved height
Run == /\ phase # "done" /\ Mode # "Stop"               \* run once, complete, then repeat
       /\ LET through == IF phase = "initial" THEN cutoff ELSE 2 \* the last two passes see both windows
              bad == IF Mode = "Equal" THEN second <= first ELSE second < first \* compare whole buckets
              reject == bad /\ Mode # "Ignore" /\ (Mode # "Late" \/ first < through) \* validate before cutoff
              ready == IF Mode = "Future" THEN 2 ELSE through \* never emit a future bucket
              a == IF first < ready /\ first # second /\ cursor < 1 THEN <<8>> ELSE <<>> \* first window alone
              b == IF second < ready /\ (cursor < 2 \/ Mode = "Repeat") THEN \* second height available
                      <<IF second = first THEN 11 ELSE 3>> ELSE <<>> \* a shared bucket contains both readings
          IN /\ refused' = reject                         \* the caller sees an explicit error
             /\ history' = IF reject /\ Mode # "Partial" THEN history ELSE history \o a \o b \* no partial write
             /\ cursor' = IF reject THEN cursor ELSE IF second < ready \/ Mode = "Skip" THEN 2 \* complete prefix
                        ELSE IF first < ready THEN 1 ELSE cursor \* only the first bucket is closed
       /\ phase' = CASE phase = "initial" -> "complete"    \* observe the first result
                     [] phase = "complete" -> "repeat"     \* all windows now closed
                     [] OTHER -> "done"                    \* retry must not duplicate
       /\ UNCHANGED <<first,second,cutoff>>                 \* no new commits between attempts
Next == Run                                              \* repeated processing of the same history
\* Reject a reversed pair without writing it, or save exactly the completed prefix once.
INV_Prefix == /\ (phase # "done" => ENABLED Next)         \* reach the final retry
              /\ (phase # "initial" =>                    \* inspect every published result
                   LET endTime == IF phase = "complete" THEN cutoff ELSE 2 \* independent expected cutoff
                       reversed == second < first         \* unsupported order, regardless of time
                       count == IF reversed \/ first >= endTime THEN 0 ELSE IF second >= endTime THEN 1 ELSE 2 \* prefix length
                   IN /\ refused = reversed              \* reject exactly the cross-bucket reversals
                      /\ cursor = count                  \* do not skip or retain completed heights
                      /\ history = (CASE count = 0 -> <<>> \* no new work or an invalid history
                                      [] count = 1 -> <<8>> \* only the earlier window is ready
                                      [] first = second -> <<11>> \* one combined total
                                      [] OTHER -> <<8,3>>)) \* both totals in commit order
Spec == Init /\ [][Next]_vars                             \* start with an empty history and follow the refreshes
================================================================================
