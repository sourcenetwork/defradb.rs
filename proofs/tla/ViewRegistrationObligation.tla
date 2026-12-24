---- MODULE ViewRegistrationObligation ----
\* A view can send a registration even when it has no refresh action.
\* Before the send, storage records a cleanup obligation. Autocommit retires
\* it with the view. An older explicit snapshot leaves retirement to a commit
\* callback; a crash can lose that callback but cannot lose the obligation.
\* A separate provider ledger settles each fact from its own evidence,
\* never from another object's failure index.
\* Rust: crates/database/db/src/txn/registry/views.rs add_view_collections;
\* crates/database/db/src/database/action/view_recovery.rs
\* checkpoint_standalone_view_cleanup and retire_standalone_view_cleanup;
\* crates/engine/acp/src/external/registration.rs register_batch_with_recovery.
\* crates/engine/vera/src/vera_rs/provider/submission.rs confirm_fresh_tx
\* does not attribute an earlier identical request to this caller.
\* crates/engine/acp/src/dac.rs register_view_objects (the default) answers a
\* plain success with no creation evidence; the model calls it "usable".

CONSTANT Guard
\* Guard selects one missing rule, or "all" for the complete protocol.
VARIABLES phase, owed, registered, evidence, ledger, certificate
\* The request phase, durable obligation, provider side effect, and fact proof.
vars == <<phase, owed, registered, evidence, ledger, certificate>>
\* Nothing has yet been sent to the provider.
Init ==
  /\ phase = "start" /\ owed = FALSE /\ registered = FALSE
  /\ evidence = "none" /\ ledger = "none" /\ certificate = FALSE
\* Store what may need cleanup, even without a refresh record.
Checkpoint ==
  /\ phase = "start" /\ phase' = "ready" /\ owed' = TRUE
  /\ UNCHANGED <<registered, evidence, ledger, certificate>>
\* A provider may apply the request and either prove that fact or lose its reply.
\* A provider without attribution (the default register_view_objects) may
\* instead answer a plain success: the object is usable, but nothing says
\* this request created it, so no creation receipt comes back.
Send ==
  /\ (phase = "ready" \/ (phase = "start" /\ Guard = "intent"))
  /\ phase' = "sent" /\ ledger' = "intent"
  /\ evidence' \in ({"created", "unknown", "usable"} \cup
         (IF Guard = "adopt" THEN {"old"} ELSE {}))
  /\ registered' = (evidence' /= "old")
  /\ UNCHANGED <<owed, certificate>>
\* The old batch rule would clear both facts after a failure at position zero.
\* A plain success confirms the fact too, as register_batch_with_recovery does
\* when the whole view batch succeeds.
Settle ==
  /\ phase = "sent" /\ phase' = "answered"
  /\ ledger' = IF Guard = "prefix" THEN "cleared"
                 ELSE IF evidence \in {"created", "usable", "old"} THEN "confirmed" ELSE ledger
  /\ UNCHANGED <<owed, registered, evidence, certificate>>
\* Save the exact certificate before attempting the database write.
\* A missing provider answer still leaves a durable intent, not ownership.
SaveCertificate ==
  /\ phase = "answered" /\ phase' = "saved"
  /\ certificate' = (evidence = "created")
  /\ UNCHANGED <<owed, registered, evidence, ledger>>
\* Autocommit can retire the obligation with the view. An explicit transaction
\* can commit from an older snapshot and leave the obligation for its callback.
Commit ==
  /\ (phase = "saved" \/ (phase = "answered" /\ Guard = "no-certificate"))
  /\ phase' = "committed" /\ owed' \in BOOLEAN
  /\ UNCHANGED <<registered, evidence, ledger, certificate>>
\* Only a successful commit can run the retirement callback.
Retire ==
  /\ phase = "committed" /\ owed /\ owed' = FALSE
  /\ UNCHANGED <<phase, registered, evidence, ledger, certificate>>
\* A crash or an abort does not remove what the abandoned request owes.
Abort ==
  /\ phase \in {"sent", "answered", "saved"} /\ phase' = "aborted"
  /\ owed' = IF Guard = "abort" THEN FALSE ELSE owed
  /\ UNCHANGED <<registered, evidence, ledger, certificate>>
\* Only the request, the provider answer, and the database commit can move it.
Next == Checkpoint \/ Send \/ Settle \/ SaveCertificate \/ Commit \/ Retire \/ Abort
Spec == Init /\ [][Next]_vars
\* An uncommitted view's external side effect is never forgotten, including
\* a plain success whose creator the provider did not name.
INV_RegistrationStaysOwed == (registered /\ phase /= "committed") => owed
\* An unattributed result cannot clear the provider intent.
INV_UnknownStaysPending == evidence = "unknown" => ledger = "intent"
\* Evidence of creation confirms the fact even after a batch error.
INV_CreatedIsConfirmed == (phase = "answered" /\ evidence = "created") => ledger = "confirmed"
\* A confirmed fact comes from this attempt: its own creation proof, or a
\* plain success to this very request, never another request's identical result.
INV_ExactAttempt == ledger = "confirmed" => evidence \in {"created", "usable"}
\* A returned creation receipt reaches storage before the view may commit.
INV_SaveBeforeCommit == (phase = "committed" /\ evidence = "created") => certificate
====
