---- MODULE ViewRegistrationBinding ----
\* Two requests may contain identical commands. The view stores its own ID
\* before the worker binds that ID to a submission. A crash can lose the
\* answer but neither an unrelated receipt nor an old term can make it ours.
\* Rust: crates/database/db/src/txn/registry/views.rs add_view_collections;
\* crates/engine/vera/src/vera_rs/worker.rs prepare_bound, bound_preparation,
\* acknowledge_app_handoff.
CONSTANT Guard
\* A switch plants one bug for a RED run.
VARIABLES intent, binding, sent, receipt, handoff, ack, active, scanned
\* The app record, worker association, execution, proof, DB outcome and ack.
vars == <<intent, binding, sent, receipt, handoff, ack, active, scanned>>
\* Both journals start empty.
Init ==
  /\ intent = FALSE /\ binding = FALSE /\ sent = FALSE
  /\ receipt = "none" /\ handoff = FALSE /\ ack = FALSE
  /\ active = TRUE /\ scanned = FALSE
\* The view records its ID and the exact objects before asking the worker.
Intent ==
  /\ ~intent /\ intent' = TRUE
  /\ UNCHANGED <<binding, sent, receipt, handoff, ack, active, scanned>>
\* The worker records the ID-to-submission association before broadcast.
Bind ==
  /\ ~binding /\ ~ack /\ (intent \/ Guard = "intent")
  /\ binding' = TRUE
  /\ UNCHANGED <<intent, sent, receipt, handoff, ack, active, scanned>>
\* A broadcast may execute; restart uses the same worker association.
Send ==
  /\ ~sent /\ (binding \/ Guard = "binding") /\ sent' = TRUE
  /\ UNCHANGED <<intent, binding, receipt, handoff, ack, active, scanned>>
\* A receipt can be for this submission or an identical-looking twin.
Read ==
  /\ sent /\ receipt = "none"
  /\ receipt' \in {"exact", "refused", "twin", "old-term", "same-height"}
  /\ UNCHANGED <<intent, binding, sent, handoff, ack, active, scanned>>
\* Only the exact receipt from the admitted term can settle the app record.
Handoff ==
  /\ intent /\ ~handoff
  /\ (receipt \in {"exact", "refused"} \/
      (Guard = "twin" /\ receipt = "twin") \/
      (Guard = "term" /\ receipt = "old-term") \/
      (Guard = "height-only" /\ receipt = "same-height"))
  /\ handoff' = TRUE
  /\ UNCHANGED <<intent, binding, sent, receipt, ack, active, scanned>>
\* The worker may forget the association only after the DB handoff commits.
Ack ==
  /\ binding /\ (handoff \/ Guard = "ack")
  /\ binding' = FALSE /\ ack' = TRUE
  /\ UNCHANGED <<intent, sent, receipt, handoff, active, scanned>>
\* Completion or crash releases the foreground owner but not its app record.
Release ==
  /\ active /\ active' = FALSE
  /\ UNCHANGED <<intent, binding, sent, receipt, handoff, ack, scanned>>
\* Maintenance can examine an abandoned intent but cannot race its owner.
Scan ==
  /\ intent /\ ~scanned /\ (~active \/ Guard = "lease")
  /\ scanned' = TRUE
  /\ UNCHANGED <<intent, binding, sent, receipt, handoff, ack, active>>
\* A settled worker is idle, and an inadmissible answer can wait indefinitely.
Park ==
  /\ ~active \/ ack \/ receipt \in {"twin", "old-term", "same-height"}
  /\ UNCHANGED vars
\* A crash loses no state here: all modeled facts are durable or re-readable.
Next == Intent \/ Bind \/ Send \/ Read \/ Handoff \/ Ack \/ Release \/ Scan \/ Park
Spec == Init /\ [][Next]_vars
\* Every provider association has a pre-existing app record.
INV_IntentFirst == binding => intent
\* Execution must leave a recoverable binding or an acknowledged handoff.
INV_BoundBeforeSend == sent => binding \/ ack
\* A twin or voided receipt never decides the view's outcome.
INV_ExactTerm == handoff => receipt \in {"exact", "refused"}
\* The worker never discards an unsettled app association.
INV_HandoffFirst == ack => handoff
\* The abandoned-work scanner may not inspect a foreground-owned attempt.
INV_Lease == scanned => ~active
====
