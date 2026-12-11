---- MODULE ViewOutcomeDelivery ----
\* A view's durable outcome and a notification on the live event bus are
\* different facts. A failed acknowledgment can replay a batch even after
\* the normal callback sent its event. Keep that send receipt on the live
\* database, not on the disposable execution lease. The callback keeps
\* the action claim until publication and recording the receipt finish.
\* An embedded host also calls recovery in small turns. The first page can
\* stay leased, so each turn remembers where the preceding turn stopped.
\* Rust: crates/database/db/src/database/action/view_outcome.rs
\* DB::reconcile_view_action_batch; and
\* crates/database/db/src/database/action/view_recovery/drive.rs
\* DB::resume_view_actions.
EXTENDS Naturals

\* Each RED turns off one rule; GREEN keeps both.
CONSTANT Guard
\* Durable outcome, catalog readiness, batch acknowledgment, live-bus
\* receipt and count, then the embedded cursor and turn count.
VARIABLES outcome, ready, ack, receipt, events, cursor, turns, visited
\* The full state, so an execution may pause.
vars == <<outcome, ready, ack, receipt, events, cursor, turns, visited>>

\* Begin before a terminal decision and before scanning any batch.
Init ==
  /\ outcome = "pending" /\ ready = FALSE /\ ack = FALSE
  /\ receipt = FALSE /\ events = 0
  /\ cursor = 0 /\ turns = 0 /\ visited = FALSE

\* A committed view or an errored action is now durable; neither says
\* whether the bus heard about it.
Decide ==
  /\ outcome = "pending"
  /\ outcome' \in {"completed", "errored"}
  /\ UNCHANGED <<ready, ack, receipt, events, cursor, turns, visited>>
\* Success must wait for its catalog to become visible.
Reload ==
  /\ outcome = "completed" /\ ~ready
  /\ ready' = TRUE
  /\ UNCHANGED <<outcome, ack, receipt, events, cursor, turns, visited>>
\* Both the original callback and replay use the same receipt. Replaying
\* before acknowledgment cannot send twice to this live bus.
Send ==
  /\ ~ack
  /\ (outcome = "errored" \/ (outcome = "completed" /\ ready))
  /\ (~receipt \/ Guard = "forget receipt")
  /\ receipt' = TRUE /\ events' = events + 1
  /\ UNCHANGED <<outcome, ready, ack, cursor, turns, visited>>
\* Storage may leave acknowledgment pending even after a send. A successful
\* acknowledgment alone retires the batch.
Acknowledge ==
  /\ receipt /\ ~ack
  /\ ack' = TRUE
  /\ UNCHANGED <<outcome, ready, receipt, events, cursor, turns, visited>>
\* A restart gives the new bus a new delivery scope. A batch still owed
\* can notify that bus; this is not exactly-once delivery across processes.
Restart ==
  /\ ~ack /\ receipt
  /\ receipt' = FALSE /\ events' = 0 /\ ready' = FALSE
  /\ cursor' = 0 /\ turns' = 0 /\ visited' = FALSE
  /\ UNCHANGED <<outcome, ack>>

\* Four active leases hide a fifth, recoverable batch. A turn examines
\* up to four, skipping leases but still advancing the cursor.
Turn ==
  /\ turns < 2
  /\ LET start == IF Guard = "reset cursor" THEN 0 ELSE cursor
     IN /\ visited' = (visited \/ start + 4 >= 5)
        /\ cursor' = IF start + 4 >= 5 THEN 0 ELSE start + 4
  /\ turns' = turns + 1
  /\ UNCHANGED <<outcome, ready, ack, receipt, events>>

\* A run interleaves notifications, acknowledgments, and recovery turns.
Next == Decide \/ Reload \/ Send \/ Acknowledge \/ Restart \/ Turn
\* Storage can stall, including after an event but before acknowledgment.
Spec == Init /\ [][Next]_vars
\* A live bus must not receive two terminal notifications for one batch.
INV_OncePerBus == events <= 1
\* A durable outcome alone cannot retire the obligation to notify.
INV_AckAfterSend == ack => receipt
\* Two bounded turns reach the fifth batch despite the leased prefix.
INV_LeasePrefixProgress == turns = 2 => visited
====
