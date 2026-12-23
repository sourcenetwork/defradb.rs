---- MODULE ViewRetiredBatch ----
\* A view's refresh action owns a durable batch through its collection's
\* owner key. Retiring the view deletes that key so a replacement refresh can
\* start. Recovery of the retired batch may still find its old record, but it
\* must acknowledge only the old batch and must never settle the replacement's
\* action record. Only an unlanded (failed) batch parks its ACP cleanup
\* evidence; a landed retired batch drops the cleanup evidence its successful
\* registration no longer owes.
\* Rust: crates/database/db/src/database/action.rs retire_active_refresh,
\* retire_root_refresh; crates/database/db/src/database/action/view_recovery.rs
\* batch_owns_action, acknowledge_view_action_batch; and
\* crates/database/db/src/database/action/view_outcome.rs
\* reconcile_view_action_batch, restore_completed_view_actions,
\* view_batch_is_retired.
CONSTANT Guard
\* Guard names the one rule to remove, or "all" to keep every rule.
VARIABLES phase, ownerKey, record, cleanup, replacement, landed, outcome
\* phase: queued -> retired -> settling -> done, or queued -> settling -> done
\* for a batch whose old attempt already settled. ownerKey is the batch ID that
\* owns the action key (0 for none); record is the visible action status;
\* cleanup is owed, parked, or none; replacement says a newer refresh owns the
\* key; landed says the old AddView commit landed; outcome is unknown,
\* completed, or failed.
vars == <<phase, ownerKey, record, cleanup, replacement, landed, outcome>>
\* Start with a durable old batch that owns the collection's action key. A
\* landed commit deleted its action record; an unlanded one still has it.
Init ==
  /\ phase = "queued"
  /\ ownerKey = 1
  /\ landed \in BOOLEAN
  /\ record = IF landed THEN "absent" ELSE "old-in-progress"
  /\ cleanup = "owed"
  /\ replacement = FALSE
  /\ outcome = "unknown"
\* Retiring the view removes its action record and its owner key atomically.
\* Refresh batches can be retired unlanded (their cleanup is None), while an
\* unlanded AddView batch cannot be retired: its version exists only when its
\* commit lands. The landed guard keeps the modeled cleanup outcome to the
\* batch that can carry it; the RED retire-unlanded guard drops it and
\* violates INV_RetiredLanded. The RED keep-owner guard models a retirement
\* that leaves the owner key in place, blocking any replacement.
Retire ==
  /\ phase = "queued" /\ (landed \/ Guard = "retire unlanded")
  /\ phase' = "retired" /\ record' = "absent"
  /\ IF Guard = "keep owner" THEN UNCHANGED ownerKey ELSE ownerKey' = 0
  /\ UNCHANGED <<cleanup, replacement, landed, outcome>>
\* A replacement can start only after the old owner key is gone.
Replace ==
  /\ phase \in {"queued", "retired"}
  /\ ownerKey /= 1
  /\ phase' = "replaced" /\ ownerKey' = 2
  /\ record' = "replacement-in-progress" /\ replacement' = TRUE
  /\ UNCHANGED <<cleanup, landed, outcome>>
\* Recovery reconciles the old batch. When the old batch no longer owns the
\* action key, it skips the action record instead of settling a replacement's.
\* The RED settle guard skips that ownership check.
Settle ==
  /\ phase \in {"queued", "retired", "replaced"}
  /\ phase' = "settling"
  /\ outcome' = IF landed THEN "completed" ELSE "failed"
  /\ IF ownerKey = 1 \/ Guard = "settle"
     THEN record' = IF landed THEN "absent" ELSE "old-errored"
     ELSE UNCHANGED record
  /\ UNCHANGED <<ownerKey, cleanup, replacement, landed>>
\* Acknowledgment deletes only the owner key that names the old batch. A
\* failed batch parks its owed ACP cleanup; a landed (completed) batch drops
\* the cleanup evidence its successful registration no longer owes. The RED
\* drop-cleanup guard forgets failed cleanup and the RED park-landed guard
\* parks a landed batch's cleanup.
Acknowledge ==
  /\ phase = "settling"
  /\ phase' = "done"
  /\ IF ownerKey = 1 THEN ownerKey' = 0 ELSE UNCHANGED ownerKey
  /\ IF Guard = "drop cleanup" THEN cleanup' = "none"
     ELSE IF outcome = "failed" /\ cleanup = "owed" THEN cleanup' = "parked"
     ELSE IF outcome = "completed" /\ Guard = "park landed" /\ cleanup = "owed"
          THEN cleanup' = "parked"
     ELSE cleanup' = "none"
  /\ UNCHANGED <<record, replacement, landed, outcome>>
\* A landed retired batch whose attempt never began is acknowledged without
\* failing a replacement and without parking cleanup it no longer owes. An
\* owned batch must settle through its attempt instead; the RED ack-owned
\* guard drops that check.
AcknowledgeRetired ==
  /\ phase \in {"queued", "retired", "replaced"}
  /\ (ownerKey /= 1 \/ Guard = "ack owned")
  /\ phase' = "done" /\ outcome' = "completed"
  /\ IF Guard = "park landed" THEN cleanup' = "parked" ELSE cleanup' = "none"
  /\ UNCHANGED <<ownerKey, record, replacement, landed>>
Next == Retire \/ Replace \/ Settle \/ Acknowledge \/ AcknowledgeRetired
Spec == Init /\ [][Next]_vars
\* A retired batch's recovery never changes a replacement's action record.
INV_ReplacementUntouched ==
  replacement => record = "replacement-in-progress"
\* A landed retired batch drops the ACP cleanup evidence it no longer owes.
INV_LandedCleanupDropped ==
  phase = "done" /\ outcome = "completed" => cleanup = "none"
\* A failed batch parks its owed ACP cleanup evidence instead of dropping it.
INV_FailedCleanupParked ==
  phase = "done" /\ outcome = "failed" => cleanup = "parked"
\* Retiring removes ownership, so a replacement is not blocked by the old key.
INV_RetireFreesOwner ==
  phase \in {"retired", "replaced"} => ownerKey /= 1
\* Only a landed batch reaches the retired phase.
INV_RetiredLanded ==
  phase = "retired" => landed
\* A completed retired batch has no owner key still naming it.
INV_RetiredAckUnowned ==
  phase = "done" /\ outcome = "completed" => ownerKey /= 1
====
