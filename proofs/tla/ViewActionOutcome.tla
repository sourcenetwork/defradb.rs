---- MODULE ViewActionOutcome ----
\* AddView and RefreshViews lose a commit answer. Their first read of the
\* action record may fail once. A missing record proves the work landed;
\* any other observation is reconciled in a fresh transaction. That
\* transaction may fail only a record it still sees. Regolith retries its
\* deciding read if the original work commits before reconciliation does.
\* The active action lease excludes a new execution of this action while
\* either decision is being made. A persistent storage outage is not an
\* outcome: the model covers a transient failed observation, not availability.
\* Rust: database/action/view_outcome.rs DB::reconcile_view_actions;
\* crates/database/db/src/txn/registry/views.rs DbTransactionRegistry::add_view_collections;
\* crates/database/db/src/view/ops.rs DB::refresh_views_as. A failed initial
\* checkpoint or registration-plan cancellation also enters Observe: the
\* materialization has not landed, but the action record already exists.
\* Failing the action and undoing its ACP registration are separate steps:
\* the record is failed first, then the cleanup claim and provider removal
\* run (views.rs add_view_collections's abandon path). Either may fail; the
\* caller then keeps the registration and parks the cleanup obligation.
EXTENDS Naturals
\* Naturals is available for the ordinary finite-state checker.
CONSTANTS ReadFails, Policy, CheckRecord, Validate, PublishCompleted, KeepOwed
\* KeepOwed parks the cleanup obligation when the claim or removal fails.
\* PublishCompleted restores notifications after the engine dropped commit callbacks.
\* ReadFails injects the first read failure. Policy is reconcile, fail, or
\* keep. CheckRecord requires presence before failure; Validate keeps the
\* transaction's snapshot valid through commit.
VARIABLES phase, landed, record, observed, snapshot, cleaned, completed, owed
\* phase is the resolver step; landed records the work's durable outcome;
\* record is absent, pending, or failed; observed is the first read result;
\* snapshot is the settlement transaction's read; cleaned tracks ACP undo;
\* owed says a durable cleanup obligation still holds the registration.
vars == <<phase, landed, record, observed, snapshot, cleaned, completed, owed>>
\* Every state a step or stutter can change.
Init ==
  /\ phase = "observe" \* Work already returned an uncertain answer.
  /\ landed \in BOOLEAN \* The work may or may not have landed.
  /\ record = IF landed THEN "absent" ELSE "pending" \* Completion deleted its record atomically.
  /\ observed = "none" /\ snapshot = "none" \* Neither follow-up has read it yet.
  /\ cleaned = FALSE \* The request still holds its ACP registrations.
  /\ completed = 0 \* An indeterminate commit has run no completion callback.
  /\ owed = FALSE \* No cleanup has been parked yet.
Observe ==
  /\ phase = "observe" \* Observe outside the settlement transaction.
  /\ observed' = IF ReadFails THEN "error" ELSE record \* A failed read says nothing about presence.
  /\ phase' = "decide" \* Choose the next operation from that observation.
  /\ UNCHANGED <<landed, record, snapshot, cleaned, completed, owed>> \* Observing changes no outcome.
Decide ==
  /\ phase = "decide" \* The first observation is available.
  /\ IF observed = "absent" \* This record cannot be recreated under the held lease.
      THEN /\ phase' = "done" /\ UNCHANGED <<record, cleaned>> \* Keep the landed outcome.
      ELSE IF Policy = "reconcile" \* Pending or unreadable both require a deciding transaction.
        THEN /\ phase' = "read" /\ UNCHANGED <<record, cleaned>> \* Read again as part of settlement.
        ELSE IF Policy = "fail" \* RED treats a failed observation as a failed commit.
          THEN /\ phase' = "done" /\ record' = "failed" /\ cleaned' = TRUE \* It can undo landed work.
          ELSE /\ phase' = "done" /\ UNCHANGED <<record, cleaned>> \* RED abandons pending work.
  /\ completed' = IF observed = "absent" /\ PublishCompleted THEN 1 ELSE completed
     \* A missing action proves completion and restores its one notification.
  /\ UNCHANGED <<landed, observed, snapshot, owed>> \* The policy does not change whether work landed.
Read ==
  /\ phase = "read" \* A fresh settlement transaction begins.
  /\ snapshot' = record /\ phase' = "write" \* Its deciding point read is validated.
  /\ UNCHANGED <<landed, record, observed, cleaned, completed, owed>> \* Reading alone settles nothing.
WorkLands ==
  /\ ~landed /\ record = "pending" /\ phase /= "done" \* An outstanding original commit may win first.
  /\ landed' = TRUE /\ record' = "absent" \* Work and action deletion land atomically.
  /\ UNCHANGED <<phase, observed, snapshot, cleaned, completed, owed>> \* A lost answer runs no callback.
Retry ==
  /\ phase = "write" /\ snapshot /= record /\ Validate \* Regolith detected a changed deciding read.
  /\ phase' = "read" \* The engine re-runs the transaction on fresh state.
  /\ UNCHANGED <<landed, record, observed, snapshot, cleaned, completed, owed>> \* An aborted attempt publishes nothing.
Settle ==
  /\ phase = "write" /\ (Validate => snapshot = record) \* Only a current snapshot commits.
  /\ IF CheckRecord /\ snapshot = "absent" \* A missing record is never recreated as failed.
      THEN /\ UNCHANGED record /\ phase' = "done" \* Keep the successful work and its ACP objects.
      ELSE /\ record' = "failed" /\ phase' = "cleanup" \* Fail only the still-present action; ACP undo follows.
  /\ UNCHANGED cleaned \* Settlement itself touches no ACP object.
  /\ completed' = IF CheckRecord /\ snapshot = "absent" /\ PublishCompleted THEN 1 ELSE completed
     \* Transactional reconciliation also restores a landed action's notification.
  /\ UNCHANGED <<landed, observed, snapshot, owed>> \* Settlement cannot change the original work's result.
\* After the action is failed, the cleanup claim and provider removal run.
\* They either remove the registration or fail; a failure parks the
\* obligation so background maintenance finishes the undo later.
Cleanup ==
  /\ phase = "cleanup" /\ phase' = "done" \* The request's last step.
  /\ \/ cleaned' = TRUE /\ UNCHANGED owed \* The provider removed the object.
     \/ /\ UNCHANGED cleaned \* The claim or removal failed; the object stays.
        /\ owed' = KeepOwed \* The guard parks the obligation; RED forgets it.
  /\ UNCHANGED <<landed, record, observed, snapshot, completed>> \* The action outcome is already durable.
Next == Observe \/ Decide \/ Read \/ WorkLands \/ Retry \/ Settle \/ Cleanup \/ UNCHANGED vars
\* Either operation advances, or a completed request remains complete.
Spec == Init /\ [][Next]_vars /\ WF_vars(Observe) /\ WF_vars(Decide) /\ WF_vars(Read) /\ WF_vars(Retry) /\ WF_vars(Settle) /\ WF_vars(Cleanup)
\* After the transient read error, runnable work is eventually scheduled.
INV_LandedIsKept == landed => (record /= "failed" /\ ~cleaned)
\* A landed operation never acquires a false failure or loses its ACP object.
INV_UnlandedSettles == (phase = "done" /\ ~landed) => (record = "failed" /\ (cleaned \/ owed))
\* An unlanded operation settles its failed action and either undoes its own
\* registration or keeps a durable obligation to undo it.
INV_LandedPublishesCompletion == (phase = "done" /\ landed) => completed = 1
\* A reconciled landed action emits exactly the completion its callback could not send.
LIVE_OutcomeSettles == <>(phase = "done")
\* A transient failed observation does not leave unfinished work behind.
====
