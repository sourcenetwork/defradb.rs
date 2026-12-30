------------------------- MODULE WindowSourceFence -------------------------
\* Rust: crates/database/db/src/downsample/execute.rs latest_doc_priority_in, refresh_source, process_source_doc_for_plan, write
\* One sample of 2 is committed. A writer tries to add 3 while a refresh
\* closes the bucket. It must either contribute to that window or be refused
\* after closure. The old snapshot cannot be published after a source change.
EXTENDS Naturals \* Count accepted samples and retries.
CONSTANT Mode                                \* one erroneous decision per red run
VARIABLES source, attempted, phase, read, total, count, height, retries \* The writer, staged snapshot and published window.
vars == <<source,attempted,phase,read,total,count,height,retries>> \* one series
Init == /\ source = 1 /\ attempted = FALSE    \* first sample only, second pending
        /\ phase = "start" /\ read = 0          \* no snapshot yet
        /\ total = 0 /\ count = 0 /\ height = 0 /\ retries = 0  \* no published window
Write == /\ ~attempted                       \* schedule the second write once
         /\ attempted' = TRUE                 \* either admitted or rejected
         /\ source' = IF height=0 \/ Mode="Late" THEN 2 ELSE source \* fence closed buckets
         /\ UNCHANGED <<phase,read,total,count,height,retries>> \* The writer alone cannot publish a window.
Read == /\ phase = "start"                    \* each attempt takes a fresh snapshot
        /\ read' = IF Mode="Capture" THEN 1 ELSE source  \* no pre-attempt data
        /\ phase' = "decide" /\ UNCHANGED <<source,attempted,total,count,height,retries>> \* Only the snapshot and next step change.
Conflict == /\ phase = "decide" /\ read # source /\ Mode # "NoFence" \* validate at commit
            /\ retries' = retries + 1           \* only one writer, one replay suffices
            /\ phase' = "start" /\ UNCHANGED <<source,attempted,read,total,count,height>> \* Leave the old window intact for retry.
Publish == /\ phase = "decide" /\ (read = source \/ Mode="NoFence") \* Require the read version to still be current.
           /\ total' = IF read=1 \/ (Mode="Replay" /\ retries>0) THEN 2 ELSE 5 \* fold again
           /\ count' = IF Mode="Duplicate" THEN read+1 ELSE read \* each sample once
           /\ height' = IF Mode="Cursor" THEN 1 ELSE read \* same source progress
           /\ phase' = "closed" /\ UNCHANGED <<source,attempted,read,retries>> \* No writer can enter the closed bucket.
Refresh == /\ phase = "closed" /\ attempted    \* a second refresh, after the writer
           /\ total' = IF Mode="Repeat" THEN total+2 ELSE total \* no duplicate application
           /\ phase' = "done" /\ UNCHANGED <<source,attempted,read,count,height,retries>> \* Keep the existing count and source position.
Next == Write \/ Read \/ Conflict \/ Publish \/ Refresh \* Interleave one write with publication and refresh.
INV_Window == /\ retries <= 1                    \* never spin on stale captured work
              /\ (phase \in {"closed","done"} => \* compare with admitted values only
                 /\ count=source /\ height=source \* Both counters follow the accepted samples.
                 /\ total = (IF source=1 THEN 2 ELSE 5)) \* A refused sample must not enter the sum.
Spec == Init /\ [][Next]_vars \* Allow completed refreshes to stay finished.
================================================================================
