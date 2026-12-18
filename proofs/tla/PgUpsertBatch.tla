-------------------------- MODULE PgUpsertBatch --------------------------
\* Each of two rows can write or hit a DO NOTHING conflict. On success,
\* publish just the writes. If a row or the reply fails, neither a later
\* SELECT nor COMMIT may expose even the first write.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert;
\* Rust: crates/database/pg-compat/src/handler/execute.rs handle_upsert,
\* run_upsert_rows and execute_sql; handler/mod.rs handle_commit_single.
EXTENDS Naturals  \* Number the input rows 1 and 2.
CONSTANT Mode  \* Green follows the handler; each other choice plants one bug.
VARIABLES writes, fail, stage, privateRows, visible  \* Inputs, progress and two views of the writes.
vars == <<writes, fail, stage, privateRows, visible>>  \* Keep the whole batch in each step.

\* A row number belongs to writes for an insert or update, not for a skip.
Init == /\ writes \in SUBSET {1, 2}  \* Both write, either one writes, or both skip.
        /\ fail \in {"Width", "Check", "Write", "Encode", "Never"}  \* Choose where to fail, if at all.
        /\ fail = "Write" => 2 \in writes  \* A skipped second row cannot fail a write.
        /\ stage = "Start"  \* Translation comes first.
        /\ privateRows = {} /\ visible = {}  \* No writes yet.

\* Check both widths before executing either row.
Start == /\ stage = "Start"  \* Read the VALUES list.
         /\ stage' = IF fail = "Width" /\ Mode # "Late" THEN "Aborted" ELSE "First"  \* Reject bad widths now.
         /\ UNCHANGED <<writes, fail, privateRows, visible>>  \* Translation writes nothing.

\* The handler skips a match with no update instead of staging a mutation.
Stage(row) == IF row \in writes \/ Mode = "Skip"  \* Only the Skip bug writes a skipped row.
              THEN privateRows \cup {row} ELSE privateRows  \* Keep all earlier writes.

First == /\ stage = "First"  \* Run the first row.
         /\ privateRows' = Stage(1)  \* Keep its write private, if any.
         /\ stage' = IF fail \in {"Width", "Check", "Write"} THEN "Aborted" ELSE "Second"  \* Stop on a row-two error.
         /\ UNCHANGED <<writes, fail, visible>>  \* Nothing is public yet.

Second == /\ stage = "Second"  \* The second row did not fail.
          /\ privateRows' = Stage(2)  \* Stage its write unless it skipped.
          /\ stage' = IF fail = "Encode" THEN "Aborted" ELSE "Ready"  \* Build the reply before committing.
          /\ visible' = IF Mode = "Early" THEN privateRows' ELSE {}  \* The Early bug publishes before encoding.
          /\ UNCHANGED <<writes, fail>>  \* Keep the original inputs.

End == /\ stage \in {"Ready", "Aborted"}  \* The handler knows the outcome.
       /\ stage' = "Done"  \* Finish the transaction.
       /\ visible' = IF Mode = "Drop" THEN {}  \* The Drop bug loses even successful writes.
                     ELSE IF stage = "Ready" \/ Mode = "Commit" THEN privateRows ELSE {}  \* Normally discard on error.
       /\ UNCHANGED <<writes, fail, privateRows>>  \* Keep the history for comparison.

Read == /\ stage = "Aborted" /\ Mode = "Read"  \* The Read bug lets a SELECT run after failure.
        /\ visible' = privateRows  \* It sees the failed batch's private writes.
        /\ UNCHANGED <<writes, fail, stage, privateRows>>  \* Reading changes nothing else.

\* Model a lost implicit commit. A concurrent write can change which rows
\* now match DO NOTHING. The engine reruns both lookups in a fresh transaction.
Retry == /\ stage = "Ready"  \* The encoded attempt has not committed.
         /\ stage' = "First"  \* Re-enter the operation before the first lookup.
         /\ writes' \in SUBSET {1, 2}  \* This attempt sees its own snapshot.
         /\ privateRows' = IF Mode = "Replay" THEN privateRows ELSE {}  \* Never carry losing rows forward.
         /\ UNCHANGED <<fail, visible>>  \* No losing reply or write was published.

Next == Start \/ First \/ Second \/ End \/ Read \/ Retry  \* The engine can replay a complete attempt.
Spec == Init /\ [][Next]_vars  \* Start empty and follow these steps, allowing pauses.

\* A bad width must stop the statement before the first write.
INV_Width == fail = "Width" => privateRows = {}  \* Nothing was staged.
\* No failed batch may expose a write, even briefly.
INV_NoPrefix == fail # "Never" => visible = {}  \* Check every step, including COMMIT.
\* A finished batch publishes exactly the rows that wrote on success and none on failure.
INV_Complete == stage = "Done" => visible = (IF fail = "Never" THEN writes ELSE {})  \* Compare row identities, not just counts.
=============================================================================
