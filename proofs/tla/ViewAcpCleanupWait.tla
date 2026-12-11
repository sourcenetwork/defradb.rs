---- MODULE ViewAcpCleanupWait ----
\* An AddView meets an external ACP cleanup claim. Autocommit can wait and
\* begin again at a fresh snapshot. An explicit transaction cannot: its
\* snapshot still contains the claim after cleanup finishes. Its retry loop
\* must exit with the cleanup error instead of asking the provider forever.
\* Cleanup of registrations already owned by a failed request is separate;
\* this model covers the retry loop, not that provider work.
\* Rust: txn/registry/views.rs DbTransactionRegistry::add_view_collections.
EXTENDS Naturals
\* Naturals counts the attempts made against the same snapshot.
CONSTANTS Explicit, FailExplicit, PinExplicit, RefreshSnapshot, EnableWake, WaitForSettlement
\* PinExplicit preserves the caller snapshot; FailExplicit exits on its claim.
\* The other switches permit waking only after settlement and refreshing the attempt.
VARIABLES phase, liveCleaning, attempts, outcome, snapshotCleaning
\* phase is the request's step; liveCleaning is the current durable claim;
\* attempts counts attempts; outcome records the response, if any.
\* snapshotCleaning records what the upcoming or latest attempt sees.
vars == <<phase, liveCleaning, attempts, outcome, snapshotCleaning>>
\* The state tuple gives stuttering and fairness their complete scope.
Init ==
  /\ phase = "attempt" \* The request starts at a snapshot holding a claim.
  /\ liveCleaning = TRUE \* The cleanup still owns its durable claim.
  /\ attempts = 0 \* No attempt has observed it yet.
  /\ outcome = "none" \* No response has been sent.
  /\ snapshotCleaning = TRUE \* Both modes start at an observation of the claim.
Attempt ==
  /\ phase = "attempt" /\ attempts < 2 \* Two attempts suffice to expose the loop.
  /\ attempts' = attempts + 1 \* Record this observation of the snapshot.
  /\ IF IF Explicit /\ ~PinExplicit THEN liveCleaning ELSE snapshotCleaning \* RED incorrectly consults the live catalog for an explicit snapshot.
        THEN IF Explicit /\ FailExplicit \* Only the caller can replace its transaction.
          THEN /\ phase' = "done" /\ outcome' = "cleanup error" \* Return instead of waiting.
          ELSE /\ phase' = "waiting" /\ outcome' = "none" \* Autocommit waits; RED also waits explicitly.
        ELSE /\ phase' = "done" /\ outcome' = "success" \* A fresh autocommit snapshot can continue.
  /\ UNCHANGED <<liveCleaning, snapshotCleaning>> \* Reading changes neither the live marker nor the snapshot.
FinishCleanup ==
  /\ liveCleaning \* The external cleanup is still in progress.
  /\ liveCleaning' = FALSE \* Its durable marker is now settled.
  /\ UNCHANGED <<phase, attempts, outcome, snapshotCleaning>> \* It changes no already-open snapshot.
Wake ==
  /\ EnableWake /\ phase = "waiting" /\ attempts = 1 \* One wake is enough to exercise a fresh retry.
  /\ (WaitForSettlement => ~liveCleaning) \* The waiter stays parked until the durable claim settles.
  /\ phase' = "attempt" \* Autocommit retries at a fresh snapshot.
  /\ snapshotCleaning' = IF ~Explicit /\ RefreshSnapshot THEN liveCleaning ELSE snapshotCleaning \* Only autocommit can replace its snapshot.
  /\ UNCHANGED <<liveCleaning, attempts, outcome>> \* Waking changes no durable value.
Next == Attempt \/ FinishCleanup \/ Wake \/ UNCHANGED vars
\* The request advances, cleanup finishes, or a completed request stays done.
Spec == Init /\ [][Next]_vars /\ WF_vars(Attempt) /\ WF_vars(Wake)
\* Fair polling and wake delivery do not assume that external cleanup ever settles.
INV_ExplicitDoesNotRetry == Explicit => attempts <= 1
\* The same explicit snapshot is never attempted twice after a cleanup claim.
INV_ExplicitNeverSucceeds == Explicit => outcome /= "success"
\* A settled live claim cannot make a stale explicit snapshot usable.
LIVE_ExplicitLoopEnds == Explicit => <>(phase = "done")
\* A scheduled explicit retry loop ends without depending on cleanup finishing.
\* After waking, the second autocommit attempt uses a snapshot without the claim.
INV_AutocommitRetriesFresh ==
  (~Explicit /\ (attempts = 2 \/ (attempts = 1 /\ phase = "attempt"))) => (~liveCleaning /\ ~snapshotCleaning)
\* If cleanup settles, autocommit eventually passes the claim gate, not necessarily all later work.
LIVE_AutocommitContinuesAfterSettlement == ~Explicit => (~liveCleaning ~> outcome = "success")
====
