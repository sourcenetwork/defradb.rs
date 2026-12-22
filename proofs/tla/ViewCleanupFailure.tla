---- MODULE ViewCleanupFailure ----
\* A waiter tries to settle a released ACP cleanup marker. A storage failure
\* must return to recovery, never grant permission to retry AddView.
\* Rust: txn/registry/views.rs DB::wait_for_view_acp_cleanup,
\* DB::mark_stale_view_acp_cleanup_claims and add_view_collections.
EXTENDS Naturals
\* Naturals supplies the bounded attempt counter.
CONSTANT Propagate
\* RED swallows the storage error and lets the caller retry.
VARIABLES phase, attempts
\* The phase records the caller's outcome; attempts counts settlement writes.
vars == <<phase, attempts>>
\* Both fields belong to every transition.
Init == phase = "settle" /\ attempts = 0
\* The marker is stale and the storage write will fail.
Settle ==
  /\ phase = "settle" \* Only the waiter writes the tombstone.
  /\ attempts' = attempts + 1 \* One failed write has occurred.
  /\ phase' = IF Propagate THEN "recovery" ELSE "retry" \* Errors must escape.
Retry ==
  /\ phase = "retry" /\ attempts < 2 \* Two writes expose the spin.
  /\ phase' = "settle" \* The unchanged marker sends AddView back to waiting.
  /\ UNCHANGED attempts \* Retrying has not written yet.
Next == Settle \/ Retry
\* Only settlement or an incorrectly allowed retry changes state.
Spec == Init /\ [][Next]_vars /\ WF_vars(Settle)
\* A scheduled settlement finishes, even when storage refuses the write.
INV_NoRetryAfterFailure == attempts > 0 => phase = "recovery"
\* A failed settlement hands control to recovery rather than another attempt.
LIVE_ReturnsToRecovery == <>(phase = "recovery")
\* The caller eventually regains control without requiring storage to recover.
====
