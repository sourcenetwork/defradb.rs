---------------------- MODULE VeraPreparationBinding ----------------------
\* The application names a durable attempt before the worker signs. A crash
\* may leave a reservation, a pending wire, or an advanced worker. The
\* app still finds its own submission even if the replay journal prunes it.
\* Rust: crates/engine/vera/src/vera_rs/worker.rs NativeWorker::{prepare_bound, bound_preparation, acknowledge, acknowledge_app_handoff, check_write}; crates/engine/vera/src/vera_rs/worker/preparation_binding.rs Bindings::{reserve, confirm, handoff, retire_advanced, forget}.
EXTENDS Naturals

\* Select one broken rule, or leave all the rules in place.
CONSTANT Fault
\* The slot's owner, the signed owner, the next sequence, and the receipt.
VARIABLES owner, wire, seq, handoff, app, current, uncertain
\* Capture all durable and volatile state for stuttering.
vars == <<owner, wire, seq, handoff, app, current, uncertain>>

\* Nothing has been reserved or signed, and this worker is usable.
Init ==
  /\ owner = 0 /\ wire = 0 /\ seq = 0 /\ handoff = 0
  /\ app = FALSE /\ current = TRUE /\ uncertain = FALSE

\* Attempt one writes its reservation while the SDK slot is empty.
Reserve ==
  /\ owner = 0 /\ wire = 0 /\ seq = 0 /\ current /\ ~uncertain
  /\ owner' = 1
  /\ UNCHANGED <<wire, seq, handoff, app, current, uncertain>>

\* The owner resumes the reserved prepare, including after reopening.
Prepare ==
  /\ owner = 1 /\ wire = 0 /\ seq = 0 /\ ~uncertain
  /\ (current \/ Fault = "reset")
  /\ wire' = 1
  /\ UNCHANGED <<owner, seq, handoff, app, current, uncertain>>

\* An unrelated caller with identical calldata must not consume the slot.
Steal ==
  /\ Fault = "steal" /\ owner = 1 /\ wire = 0 /\ current /\ ~uncertain
  /\ wire' = 2
  /\ UNCHANGED <<owner, seq, handoff, app, current, uncertain>>

\* A verified receipt is tagged before the SDK may advance. Value one stores
\* only a digest; value two also copies the credential-bearing active request.
Tag ==
  /\ wire = 1 /\ handoff = 0 /\ current /\ ~uncertain
  /\ handoff' = IF Fault = "retainCalldata" THEN 2 ELSE 1
  /\ UNCHANGED <<owner, wire, seq, app, current, uncertain>>

\* Advancing releases the SDK slot but not the application handoff.
Advance ==
  /\ wire = 1 /\ (handoff = 1 \/ Fault = "advance")
  /\ current /\ ~uncertain
  /\ seq' = 1 /\ wire' = 0
  /\ UNCHANGED <<owner, handoff, app, current, uncertain>>

\* The active marker retires only after the SDK advances. The handoff is
\* an independent file, directly addressed by the application ID.
Retire ==
  /\ owner = 1 /\ (seq = 1 \/ Fault = "earlyRetire") /\ ~uncertain
  /\ owner' = 0
  /\ UNCHANGED <<wire, seq, handoff, app, current, uncertain>>

\* The application stores the mapping before acknowledging it.
AppAck ==
  /\ seq = 1 /\ owner = 0 /\ handoff = 1 /\ ~app
  /\ app' = TRUE
  /\ UNCHANGED <<owner, wire, seq, handoff, current, uncertain>>

\* Pruning the replay journal cannot remove the private handoff.
Forget ==
  /\ seq = 1 /\ handoff = 1 /\ (app \/ Fault = "prune") /\ ~uncertain
  /\ handoff' = 0
  /\ UNCHANGED <<owner, wire, seq, app, current, uncertain>>

\* The SDK state was replaced after reservation by a different signer.
Reset ==
  /\ current /\ owner = 1 /\ wire = 0 /\ seq = 0
  /\ current' = FALSE
  /\ UNCHANGED <<owner, wire, seq, handoff, app, uncertain>>

\* A failed persistence call may have replaced the file. Do not use memory.
Uncertain ==
  /\ ~uncertain /\ owner = 1 /\ wire = 0 /\ current
  /\ uncertain' = TRUE
  /\ UNCHANGED <<owner, wire, seq, handoff, app, current>>

\* Reopen syncs the directory before it trusts the reloaded state.
Reopen ==
  /\ uncertain
  /\ uncertain' = FALSE
  /\ UNCHANGED <<owner, wire, seq, handoff, app, current>>

\* The broken worker allows another prepare while its state is uncertain.
UsePoisoned ==
  /\ Fault = "uncertain" /\ uncertain /\ owner = 1 /\ wire = 0
  /\ wire' = 2
  /\ UNCHANGED <<owner, seq, handoff, app, current, uncertain>>

\* These are all transitions visible at persistence boundaries.
Next == Reserve \/ Prepare \/ Steal \/ Tag \/ Advance \/ Retire \/ AppAck \/ Forget
        \/ Reset \/ Uncertain \/ Reopen \/ UsePoisoned \/ UNCHANGED vars
\* Crashing between durable writes is a stutter.
Spec == Init /\ [][Next]_vars
\* Only the reserved attempt may sign for the slot.
SlotOwner == wire # 2
\* The active marker must remain available as long as the SDK can own the slot.
ActiveSurvives == wire = 1 => owner = 1
\* A foreign worker must not adopt an old reservation.
NoResetAlias == ~current => wire = 0
\* An advanced SDK cannot make an unacknowledged mapping disappear.
HandoffSurvives == seq = 1 /\ ~app => handoff = 1
\* The retained file never copies raw calldata, even before the SDK advances.
HandoffHasNoCalldata == handoff # 2
\* No wire is produced from uncertain in-memory state.
NoPoisonedUse == uncertain => wire = 0
=============================================================================
