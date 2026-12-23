---- MODULE ViewRegistrationJournal ----
\* Defra writes a plan before using the provider. It releases only the
\* groups it actually sends. A replacement journal or an old backup can
\* miss a released ID, so the parked scanner keeps that ID for later.
\* The view's terminal action can release its keys while evidence stays owed.
\* A failed plan cancellation settles the action without replacing the
\* durable released phase with the caller's older in-memory plan.
\* Rust: crates/database/db/src/database/action/view_recovery.rs
\* DB::edit_registration_checkpoint, DB::recover_view_action_batch,
\* DB::recover_bound_view_registrations;
\* crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections;
\* crates/engine/vera/src/vera_rs/provider/bound_registration.rs
\* VeraRsProvider::confirm_bound_registration.
CONSTANT Guard
\* The guard selector turns one wrong rule on for a RED run.
VARIABLES phase, worker, queued, prepared, effect, answer, known, owed, action
\* These are the DB slot, mounted journal, effect, lookup, durable handoff,
\* retained lookup ID, and action ownership.
vars == <<phase, worker, queued, prepared, effect, answer, known, owed, action>>
\* The plan names the original journal, which is mounted at first.
Init ==
  /\ phase = "planned" /\ worker = "original" /\ effect = FALSE
  /\ queued = FALSE /\ prepared = FALSE
  /\ answer = "none" /\ known = FALSE /\ owed = TRUE /\ action = "live"
\* A fallback not needed by the caller never gets released.
Release ==
  /\ phase = "planned" /\ action = "live" /\ phase' = "released"
  /\ UNCHANGED <<worker, queued, prepared, effect, answer, known, owed, action>>
\* Only a released slot can queue the worker's local preparation.
\* The application drops its DB transaction before this is queued.
Queue ==
  /\ owed /\ ~queued /\ action = "live"
  /\ (phase = "released" \/ Guard = "before-release")
  /\ queued' = TRUE
  /\ UNCHANGED <<phase, worker, prepared, effect, answer, known, owed, action>>
\* A queued local preparation can finish after its caller has stopped.
\* The worker checks its own journal while it holds the SDK worker guard.
Prepare ==
  /\ queued /\ owed /\ ~prepared
  /\ (worker = "original" \/ Guard = "wrong-worker")
  /\ prepared' = TRUE
  /\ UNCHANGED <<phase, worker, queued, effect, answer, known, owed, action>>
\* The exact journal can send its bound wire even when maintenance owns it.
Execute ==
  /\ prepared /\ owed /\ ~effect
  /\ (worker = "original" \/ Guard = "wrong-worker")
  /\ effect' = TRUE
  /\ UNCHANGED <<phase, worker, queued, prepared, answer, known, owed, action>>
\* Losing the caller settles the action but cannot lose its lookup key.
Stop ==
  /\ action = "live" /\ action' = "terminal"
  /\ phase' = IF Guard = "stale-plan" THEN "planned" ELSE phase
     \* RED overwrites a durable release after cancellation loses its answer.
  /\ UNCHANGED <<worker, queued, prepared, effect, answer, known, owed>>
\* The mount can be another journal or an older copy of the original.
Mount ==
  /\ worker' \in {"original", "other", "old-copy"}
  /\ (worker' /= "old-copy" \/ action /= "live")
  /\ answer' = "none"
  /\ UNCHANGED <<phase, queued, prepared, effect, known, owed, action>>
\* An old copy can have the same identity but lack the binding or receipt.
\* Even the original journal's receipt can be missing after retention.
Lookup ==
  /\ action /= "live" /\ owed /\ answer = "none"
  /\ answer' \in (IF worker = "original" /\ effect
                    THEN {"certified", "missing"} ELSE {"missing"})
  /\ UNCHANGED <<phase, worker, queued, prepared, effect, known, owed, action>>
\* A certified receipt can retire the ID once the application owns the answer.
Record ==
  /\ answer = "certified" /\ ~known /\ known' = TRUE
  /\ UNCHANGED <<phase, worker, queued, prepared, effect, answer, owed, action>>
\* A never-released slot or an already known handoff can be retired.
Forget ==
  /\ action /= "live" /\ owed
  /\ (phase = "planned" \/ known
       \/ (effect /\ answer = "missing" /\ Guard = "different-miss" /\ worker = "other")
       \/ (effect /\ answer = "missing" /\ Guard = "old-copy-miss" /\ worker = "old-copy"))
  /\ owed' = FALSE
  /\ UNCHANGED <<phase, worker, queued, prepared, effect, answer, known, action>>
\* Moving provider work aside is independent of whether the answer is known.
RetireAction ==
  /\ action = "terminal" /\ action' = "retired"
  /\ (Guard /= "block-action" \/ ~owed)
  /\ owed' = IF Guard = "discard-parked" THEN FALSE ELSE owed
  /\ UNCHANGED <<phase, worker, queued, prepared, effect, answer, known>>
\* This observation records the journal that actually performed the effect.
WrongExecution == (Prepare \/ Execute) /\ worker /= "original"
\* All transitions are caller, provider, or maintenance actions.
Next == Release \/ Queue \/ Prepare \/ Execute \/ Stop \/ Mount \/ Lookup \/ Record \/ Forget \/ RetireAction
\* Missing evidence may keep waiting, so stuttering is permitted.
Spec == Init /\ [][Next]_vars
\* When maintenance can write, it eventually clears the settled action keys.
HealthySpec == Spec /\ WF_vars(RetireAction)
\* No effect may precede the durable dispatch release.
INV_ReleaseFirst == prepared => phase = "released"
\* A different journal cannot perform an attempt intended for the original.
INV_OriginalOnly == [][~WrongExecution]_vars
\* A released slot keeps its ID until the outcome is known.
INV_RetainReleased == (phase = "released" /\ ~known) => owed
\* Waiting for Vera does not disable an otherwise healthy local retirement.
LIVE_RetireAction == (action = "terminal") ~> (action = "retired")
====
