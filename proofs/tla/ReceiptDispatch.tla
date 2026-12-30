--------------------------- MODULE ReceiptDispatch ---------------------------
\* A commit owner can hand over events before the engine reports a receipt.
\* The dispatch worker must never leave the stream asleep, send later events
\* too soon, repeat or skip a batch, publish an abort, or call a subscriber
\* inside the engine callback.
\* Rust: crates/engine/storage/src/backends/regolith/event_order.rs EventOrder::bind, EventOrder::hand_over, EventOrder::drain
EXTENDS Sequences                                                        \* Compare the exact delivery order.
CONSTANT Fault                                                           \* Break one dispatch guarantee at a time.
VARIABLES phase, late, commit, later, awake, inline, sent                 \* Track the owner, the engine and the delivery worker.
vars == <<phase,late,commit,later,awake,inline,sent>>                      \* The later event may already be waiting.
Init == /\ phase = "first" /\ late \in BOOLEAN /\ commit \in BOOLEAN      \* Either the owner or the engine can finish first.
        /\ later \in BOOLEAN /\ awake = FALSE /\ inline = FALSE           \* No callback is running yet.
        /\ sent = <<>>                                                    \* Nothing has been published.
First == /\ phase = "first" /\ phase' = "second"                         \* One half is ready; neither half may publish alone.
         /\ sent' = IF late /\ later /\ Fault = "early" THEN <<2>> ELSE <<>> \* A pending slot holds the later receipt back.
         /\ UNCHANGED <<late,commit,later,awake,inline>>                   \* Wait for the other half.
Second == /\ phase = "second" /\ phase' = "drain"                        \* The second arrival must arrange a drain.
          /\ awake' = (~late \/ Fault # "miss")                          \* A late outcome wakes the waiting owner task.
          /\ inline' = (late /\ Fault = "inline")                        \* The engine must not call subscribers itself.
          /\ UNCHANGED <<late,commit,later,sent>>                         \* Record the outcome before publishing.
Later == IF later THEN <<2>> ELSE <<>>                                     \* A later ready batch becomes eligible.
Earlier == IF commit \/ Fault = "abort" THEN <<1>> ELSE <<>>                 \* Aborted work has no events to deliver.
Drain == /\ phase = "drain" /\ phase' = "done"                           \* A worker consumes the ordered queue.
         /\ sent' = IF ~awake THEN <<>> ELSE IF Fault = "twice" THEN Earlier \o Earlier \o Later \* A missed wake strands work; two drains must not repeat it.
                    ELSE IF Fault = "hold" THEN Earlier ELSE Earlier \o Later    \* Resolve the held slot before delivering later events.
         /\ UNCHANGED <<late,commit,later,awake,inline>>                   \* Delivery cannot change the recorded outcome.
Next == First \/ Second \/ Drain                                           \* No later writer is needed to make progress.
\* Neither handover order can publish early, invoke clients inside the engine, lose or repeat a batch.
INV_Delivery == /\ ~inline /\ (phase # "done" => sent = <<>>)            \* Wait for both messages and run off the engine callback.
                /\ (phase = "done" => (awake /\ sent =                   \* The late outcome itself enables publication.
                      (IF commit THEN <<1>> ELSE <<>>) \o Later))          \* Aborted slots release the remainder exactly once.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
