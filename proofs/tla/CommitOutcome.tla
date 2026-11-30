--------------------------- MODULE CommitOutcome ---------------------------
\* A writer sends a commit. Its reply can vanish even when the write survives.
\* The classifications model TransactionError::commit_outcome in
\* crates/engine/query/src/error.rs and record_commit_outcome in
\* crates/database/db/src/txn/registry/lifecycle.rs.
CONSTANTS FalseRefusal, EarlyAck \* Plant false refusal or premature acknowledgement.
VARIABLES phase, reply, visible, durable \* Track the attempt, answer, and effect.
vars == <<phase, reply, visible, durable>> \* These are all the moving pieces.
Init == /\ phase = "open" \* The writer has yet to submit its work.
        /\ reply = "none" \* The client has heard nothing.
        /\ visible = FALSE \* Readers cannot yet see the write.
        /\ durable = FALSE \* The disk has no durable record.
Submit == /\ phase = "open" \* Only an open transaction can be submitted.
          /\ phase' = "pending" \* The storage engine now owns the attempt.
          /\ UNCHANGED <<reply, visible, durable>> \* No effects yet.
Refuse == /\ phase = "pending" \* Validation runs before persistence.
          /\ phase' = "done" \* This attempt ended.
          /\ reply' = IF reply = "none" THEN "not_committed" ELSE reply \* A lost reply stays lost.
          /\ UNCHANGED <<visible, durable>> \* Validation wrote nothing.
Persist == /\ phase = "pending" \* The accepted write reaches disk.
           /\ phase' = "stored" /\ durable' = TRUE \* It now survives restart.
           /\ UNCHANGED <<reply, visible>> \* Readers still await publication.
Publish == /\ phase = "stored" \* Publish the durable write to new readers.
           /\ phase' = "published" /\ visible' = TRUE \* Reads now see it.
           /\ UNCHANGED <<reply, durable>> \* The client can still lose the reply.
Ack == /\ phase = "published" \/ (EarlyAck /\ phase = "stored") \* Wait for publication.
       /\ reply = "none" \* Only a client still listening can receive success.
       /\ phase' = "done" /\ reply' = "committed" \* The client has its answer.
       /\ UNCHANGED <<visible, durable>> \* Sending the answer changes no data.
LoseReply == /\ phase \in {"pending", "stored", "published"} \* Cancel or disconnect.
             /\ reply = "none" /\ reply' = "unknown" \* No answer can be confirmed.
             /\ UNCHANGED <<phase, visible, durable>> \* The write can still land.
IoError == /\ phase \in {"pending", "stored", "published"} \* Storage reports an error.
           /\ reply = "none" /\ phase' = "done" \* Stop the attempt.
           /\ reply' = IF FalseRefusal THEN "not_committed" ELSE "unknown" \* The disk may have it.
           /\ UNCHANGED <<visible, durable>> \* The error cannot erase the disk.
Restart == /\ phase # "open" \* Crash and reopen the same database.
           /\ phase' = "done" /\ visible' = durable \* Replay the durable write.
           /\ reply' = IF reply = "none" THEN "unknown" ELSE reply \* No answer disappears.
           /\ UNCHANGED durable \* The durable record survives.
Next == Submit \/ Refuse \/ Persist \/ Publish \/ Ack \/ LoseReply \/ IoError \/ Restart \* All steps.
Spec == Init /\ [][Next]_vars \* Start empty and allow any sequence of steps.
\* A refused write has no effect now or after restart.
NoRefusedEffect == reply = "not_committed" => ~visible /\ ~durable
\* An acknowledged write is already visible and remains on disk.
AcknowledgedEffect == reply = "committed" => visible /\ durable
=============================================================================
