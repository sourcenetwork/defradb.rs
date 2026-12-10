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
CONSTANTS Explicit, FailExplicit
\* Explicit chooses the caller-owned snapshot; FailExplicit enables its exit.
VARIABLES phase, liveCleaning, attempts, outcome
\* phase is the request's step; liveCleaning is the current durable claim;
\* attempts counts attempts; outcome records the response, if any.
vars == <<phase, liveCleaning, attempts, outcome>>
\* The state tuple gives stuttering and fairness their complete scope.
Init ==
  /\ phase = "attempt" \* The request starts at a snapshot holding a claim.
  /\ liveCleaning = TRUE \* The cleanup still owns its durable claim.
  /\ attempts = 0 \* No attempt has observed it yet.
  /\ outcome = "none" \* No response has been sent.
Attempt ==
  /\ phase = "attempt" /\ attempts < 2 \* Two attempts suffice to expose the loop.
  /\ attempts' = attempts + 1 \* Record this observation of the snapshot.
  /\ IF Explicit \/ liveCleaning \* An explicit snapshot always retains its claim.
        THEN IF Explicit /\ FailExplicit \* Only the caller can replace its transaction.
          THEN /\ phase' = "done" /\ outcome' = "cleanup error" \* Return instead of waiting.
          ELSE /\ phase' = "waiting" /\ outcome' = "none" \* Autocommit waits; RED also waits explicitly.
        ELSE /\ phase' = "done" /\ outcome' = "success" \* A fresh autocommit snapshot can continue.
  /\ UNCHANGED liveCleaning \* Reading the claim never finishes cleanup.
FinishCleanup ==
  /\ liveCleaning \* The external cleanup is still in progress.
  /\ liveCleaning' = FALSE \* Its durable marker is now settled.
  /\ UNCHANGED <<phase, attempts, outcome>> \* It changes no caller-owned snapshot.
Wake ==
  /\ phase = "waiting" /\ ~liveCleaning \* The cleanup's completion wakes its waiters.
  /\ phase' = "attempt" \* Autocommit retries at a fresh snapshot.
  /\ UNCHANGED <<liveCleaning, attempts, outcome>> \* Waking changes no durable value.
Next == Attempt \/ FinishCleanup \/ Wake \/ UNCHANGED vars
\* The request advances, cleanup finishes, or a completed request stays done.
Spec == Init /\ [][Next]_vars /\ WF_vars(Attempt)
\* Start with a claim; a continuously runnable attempt is eventually polled.
INV_ExplicitDoesNotRetry == Explicit => attempts <= 1
\* The same explicit snapshot is never attempted twice after a cleanup claim.
INV_ExplicitNeverSucceeds == Explicit => outcome /= "success"
\* A settled live claim cannot make a stale explicit snapshot usable.
LIVE_ExplicitLoopEnds == Explicit => <>(phase = "done")
\* A scheduled explicit retry loop ends without depending on cleanup finishing.
====
