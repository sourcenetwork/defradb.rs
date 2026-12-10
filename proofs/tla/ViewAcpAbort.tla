---- MODULE ViewAcpAbort ----
\* An explicit AddView prepares an external registration before its statement
\* succeeds. The transaction then owns cleanup: an abort runs its callback,
\* a commit drops it. Cleanup keeps objects a committed twin uses. This
\* abstracts the already modeled validated claim protocol as one cleanup step.
\* Rust: txn/registry/views.rs add_view_attempt; DB::abandon_view_acp_registrations.
EXTENDS Naturals
\* Naturals provides the standard finite-state definitions.
CONSTANTS Commit, AbortHook, OnlyOnAbort
\* Commit chooses the outcome; AbortHook retains cleanup ownership;
\* OnlyOnAbort prevents successful commits from running their abort callback.
VARIABLES phase, registered, twin
\* phase tracks the lifecycle; registered is provider state; twin is other usage.
vars == <<phase, registered, twin>>
\* Every action describes the whole state tuple.
Init ==
  /\ phase = "prepared" \* The explicit statement has succeeded.
  /\ registered = TRUE \* Its external object exists before commit.
  /\ twin \in BOOLEAN \* Another committed view may use the same object.
Finish ==
  /\ phase = "prepared" \* The transaction ends exactly once.
  /\ phase' = IF AbortHook /\ (~Commit \/ ~OnlyOnAbort)
                THEN "cleanup" ELSE "done" \* Only abort transfers ownership to cleanup.
  /\ UNCHANGED <<registered, twin>> \* Ending alone does not contact the provider.
Cleanup ==
  /\ phase = "cleanup" \* The abort callback owns this cleanup.
  /\ registered' = twin \* Existing validated claims preserve a committed twin.
  /\ phase' = "done" \* Cleanup finishes this transaction's responsibility.
  /\ UNCHANGED twin \* This callback creates no other view.
Next == Finish \/ Cleanup \/ (phase = "done" /\ UNCHANGED vars)
\* The owner ends, its callback runs, and a completed lifecycle stays done.
Spec == Init /\ [][Next]_vars /\ WF_vars(Finish) /\ WF_vars(Cleanup)
\* Runnable transaction endings and cleanup callbacks are eventually polled.
INV_AbortSettles == (~Commit /\ phase = "done") => registered = twin
\* An aborted transaction leaves only registrations a committed twin needs.
INV_CommitKeeps == Commit => registered
\* A committed view never loses its own external registration.
LIVE_LifecycleEnds == <>(phase = "done")
\* A scheduled lifecycle reaches its terminal state.
====
