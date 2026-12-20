---- MODULE ViewRegistrationHandoffRecovery ----
\* Defra can already own an exact receipt when Vera removes its local record.
\* A lost answer then makes lookup say "missing", but cannot erase the receipt.
\* Rust: crates/database/db/src/database/action/view_recovery.rs
\* DB::recover_bound_view_registrations.
CONSTANT Guard
\* The mutation either ignores a durable receipt or trusts a bare miss.
VARIABLES worker, durable, retired
\* These are the worker's retained record, the DB receipt, and the parked ID.
vars == <<worker, durable, retired>>
\* A lookup can initially be absent, or the worker can already hold a receipt.
Init ==
  /\ worker \in {"retained", "absent"}
  /\ durable = FALSE /\ retired = FALSE
\* Put the exact verified receipt in Defra before asking Vera to forget it.
Checkpoint ==
  /\ worker = "retained" /\ ~durable /\ durable' = TRUE
  /\ UNCHANGED <<worker, retired>>
\* Vera drops the handoff. A crash can lose the answer and leave the DB ID.
AckLosesAnswer ==
  /\ durable /\ worker = "retained" /\ worker' = "absent"
  /\ UNCHANGED <<durable, retired>>
\* Replaying the ack with a durable receipt can finish even after deletion.
\* A lookup miss alone is never evidence that an unproved attempt is settled.
Recover ==
  /\ worker = "absent" /\ ~retired
  /\ ((durable /\ Guard /= "lookup-first") \/ Guard = "trust-miss")
  /\ retired' = TRUE
  /\ UNCHANGED <<worker, durable>>
\* Nothing else changes either durable record.
Next == Checkpoint \/ AckLosesAnswer \/ Recover
\* When maintenance can run, enabled recovery is eventually attempted.
Spec == Init /\ [][Next]_vars /\ WF_vars(Recover)
\* A bare miss cannot release the unproved application's attempt ID.
INV_RetireNeedsReceipt == retired => durable
\* A lost acknowledgement does not strand a receipt the DB already owns.
LIVE_DurableHandoffRetires == (durable /\ worker = "absent") ~> retired
====
