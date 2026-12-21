---- MODULE ViewAcpCleanupWait ----
\* An AddView meets an external ACP cleanup claim. Autocommit can wait and
\* begin again at a fresh snapshot. An explicit transaction cannot: its
\* snapshot still contains the claim after cleanup finishes. Its retry loop
\* must exit with the cleanup error instead of asking the provider forever.
\* Cleanup of registrations already owned by a failed request is separate;
\* this model covers the retry loop, not that provider work.
\* The cleanup's tombstone commit can fail: its in-memory claim is released
\* and its waiters woken while the durable marker stays live. A woken waiter
\* must settle that stale marker before it lets autocommit retry.
\* Settlement succeeds in this model; ViewCleanupFailure covers a waiter
\* whose own storage write fails and must instead return to recovery.
\* Rust: txn/registry/views.rs DbTransactionRegistry::add_view_collections,
\* DB::finish_view_acp_cleanup, DB::wait_for_view_acp_cleanup and
\* DB::mark_stale_view_acp_cleanup_claims.
EXTENDS Naturals
\* Naturals counts the attempts made against the same snapshot.
CONSTANTS Explicit, FailExplicit, PinExplicit, RefreshSnapshot, EnableWake, WaitForSettlement, SettleStale
\* PinExplicit preserves the caller snapshot; FailExplicit exits on its claim.
\* The other switches permit waking only after settlement and refreshing the attempt.
\* SettleStale lets a woken waiter settle a durable marker its released claim left behind.
VARIABLES phase, liveCleaning, attempts, outcome, snapshotCleaning, claimHeld
\* phase is the request's step; liveCleaning is the current durable claim;
\* attempts counts attempts; outcome records the response, if any.
\* snapshotCleaning records what the upcoming or latest attempt sees.
\* claimHeld says the cleanup still holds its in-memory claim and event.
vars == <<phase, liveCleaning, attempts, outcome, snapshotCleaning, claimHeld>>
\* The state tuple gives stuttering and fairness their complete scope.
Init ==
  /\ phase = "attempt" \* The request starts at a snapshot holding a claim.
  /\ liveCleaning = TRUE \* The cleanup still owns its durable claim.
  /\ attempts = 0 \* No attempt has observed it yet.
  /\ outcome = "none" \* No response has been sent.
  /\ snapshotCleaning = TRUE \* Both modes start at an observation of the claim.
  /\ claimHeld = TRUE \* The cleanup holds its in-memory claim too.
Attempt ==
  /\ phase = "attempt" /\ attempts < 2 \* Two attempts suffice to expose the loop.
  /\ attempts' = attempts + 1 \* Record this observation of the snapshot.
  /\ IF IF Explicit /\ ~PinExplicit THEN liveCleaning ELSE snapshotCleaning \* RED incorrectly consults the live catalog for an explicit snapshot.
        THEN IF Explicit /\ FailExplicit \* Only the caller can replace its transaction.
          THEN /\ phase' = "done" /\ outcome' = "cleanup error" \* Return instead of waiting.
          ELSE /\ phase' = "waiting" /\ outcome' = "none" \* Autocommit waits; RED also waits explicitly.
        ELSE /\ phase' = "done" /\ outcome' = "success" \* A fresh autocommit snapshot can continue.
  /\ UNCHANGED <<liveCleaning, snapshotCleaning, claimHeld>> \* Reading changes neither the live marker nor the snapshot.
FinishCleanup ==
  /\ liveCleaning /\ claimHeld \* The external cleanup is still in progress.
  /\ liveCleaning' = FALSE \* Its tombstone commit settles the durable marker.
  /\ claimHeld' = FALSE \* Then it releases its claim and sets the event.
  /\ UNCHANGED <<phase, attempts, outcome, snapshotCleaning>> \* It changes no already-open snapshot.
\* The tombstone commit fails: the claim is released anyway, the marker stays.
FailTombstone ==
  /\ liveCleaning /\ claimHeld \* The cleanup is still in progress.
  /\ claimHeld' = FALSE \* It releases its claim and sets the event.
  /\ UNCHANGED <<phase, attempts, outcome, snapshotCleaning, liveCleaning>> \* The durable marker is still live.
\* A woken waiter finds no in-memory claim but a live marker, and settles it.
SettleStaleClaim ==
  /\ SettleStale /\ phase = "waiting" \* Only a parked waiter looks again.
  /\ ~claimHeld /\ liveCleaning \* Nobody owns the marker any more.
  /\ liveCleaning' = FALSE \* Its own transaction marks it cleaned.
  /\ UNCHANGED <<phase, attempts, outcome, snapshotCleaning, claimHeld>> \* The waiter is still parked.
Wake ==
  /\ EnableWake /\ phase = "waiting" /\ attempts = 1 \* One wake is enough to exercise a fresh retry.
  /\ ~claimHeld \* The event fires only once the claim is released.
  /\ (WaitForSettlement => ~liveCleaning) \* The waiter stays parked until the durable claim settles.
  /\ phase' = "attempt" \* Autocommit retries at a fresh snapshot.
  /\ snapshotCleaning' = IF ~Explicit /\ RefreshSnapshot THEN liveCleaning ELSE snapshotCleaning \* Only autocommit can replace its snapshot.
  /\ UNCHANGED <<liveCleaning, attempts, outcome, claimHeld>> \* Waking changes no durable value.
Next == Attempt \/ FinishCleanup \/ FailTombstone \/ SettleStaleClaim \/ Wake \/ UNCHANGED vars
\* The request advances, cleanup finishes or fails, or a completed request stays done.
Spec == Init /\ [][Next]_vars /\ WF_vars(Attempt) /\ WF_vars(Wake) /\ WF_vars(SettleStaleClaim)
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
\* Once the cleanup releases its claim, even after a failed tombstone, autocommit gets past the claim gate.
LIVE_AutocommitContinuesAfterRelease == ~Explicit => (~claimHeld ~> outcome = "success")
====
