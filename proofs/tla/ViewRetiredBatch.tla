---- MODULE ViewRetiredBatch ----
\* A view's refresh action owns a durable batch through its collection's
\* owner key. Retiring the view deletes that key so a replacement refresh can
\* start. Recovery of the retired batch may still find its old record, but it
\* must acknowledge only the old batch and must never settle the replacement's
\* action record. Any ACP cleanup evidence in the old batch remains parked.
\* Rust: crates/database/db/src/database/action.rs retire_active_refresh,
\* retire_root_refresh; crates/database/db/src/database/action/view_recovery.rs
\* batch_owns_action, acknowledge_view_action_batch; and
\* crates/database/db/src/database/action/view_outcome.rs
\* reconcile_view_action_batch, restore_completed_view_actions,
\* view_batch_is_retired.
CONSTANT Guard
\* Guard names the one rule to remove, or "all" to keep every rule.
VARIABLES phase, ownerKey, record, cleanup, replacement
\* phase: queued -> retired -> settling -> done, or queued -> settling -> done
\* for a batch whose old attempt already settled. ownerKey is the batch ID that
\* owns the action key (0 for none); record is the visible action status;
\* cleanup is none, owed, or parked; replacement says a newer refresh owns the
\* key.
vars == <<phase, ownerKey, record, cleanup, replacement>>
\* Start with a durable old batch that owns the collection's action key.
Init ==
  /\ phase = "queued"
  /\ ownerKey = 1
  /\ record = "old-in-progress"
  /\ cleanup = "owed"
  /\ replacement = FALSE
\* Retiring the view removes its action record and its owner key atomically.
\* The RED keep-owner guard models a retirement that leaves the owner key in
\* place, blocking any replacement.
Retire ==
  /\ phase = "queued"
  /\ phase' = "retired" /\ record' = "absent"
  /\ IF Guard = "keep owner" THEN UNCHANGED ownerKey ELSE ownerKey' = 0
  /\ UNCHANGED <<cleanup, replacement>>
\* A replacement can start only after the old owner key is gone.
Replace ==
  /\ phase \in {"queued", "retired"}
  /\ ownerKey /= 1
  /\ phase' = "replaced" /\ ownerKey' = 2
  /\ record' = "replacement-in-progress" /\ replacement' = TRUE
  /\ UNCHANGED cleanup
\* Recovery reconciles the old batch. When the old batch no longer owns the
\* action key, it skips the action record instead of settling a replacement's.
\* The RED settle guard skips that ownership check.
Settle ==
  /\ phase \in {"queued", "retired", "replaced"}
  /\ phase' = "settling"
  /\ IF ownerKey = 1 \/ Guard = "settle"
     THEN record' = "old-errored"
     ELSE UNCHANGED record
  /\ UNCHANGED <<ownerKey, cleanup, replacement>>
\* Acknowledgment deletes only the owner key that names the old batch. A
\* retired batch's ACP cleanup evidence is parked instead of dropped. The RED
\* drop-cleanup guard forgets it.
Acknowledge ==
  /\ phase = "settling"
  /\ phase' = "done"
  /\ IF ownerKey = 1 THEN ownerKey' = 0 ELSE UNCHANGED ownerKey
  /\ IF Guard = "drop cleanup" THEN UNCHANGED cleanup
     ELSE cleanup' = IF cleanup /= "owed" THEN cleanup
                     ELSE IF ownerKey = 1 THEN "none" ELSE "parked"
  /\ UNCHANGED <<record, replacement>>
\* A retired batch whose attempt never began is acknowledged without failing a
\* replacement and without losing its cleanup evidence.
AcknowledgeRetired ==
  /\ phase \in {"queued", "retired", "replaced"}
  /\ ownerKey /= 1
  /\ phase' = "done"
  /\ IF Guard = "drop cleanup" THEN UNCHANGED cleanup
     ELSE cleanup' = IF cleanup = "owed" THEN "parked" ELSE cleanup
  /\ UNCHANGED <<ownerKey, record, replacement>>
Next == Retire \/ Replace \/ Settle \/ Acknowledge \/ AcknowledgeRetired
Spec == Init /\ [][Next]_vars
\* A retired batch's recovery never changes a replacement's action record.
INV_ReplacementUntouched ==
  replacement => record = "replacement-in-progress"
\* An acknowledged retired batch parks its ACP cleanup evidence instead of
\* dropping it.
INV_RetiredCleanupParked ==
  phase = "done" => cleanup /= "owed"
\* Retiring removes ownership, so a replacement is not blocked by the old key.
INV_RetireFreesOwner ==
  phase \in {"retired", "replaced"} => ownerKey /= 1
====
