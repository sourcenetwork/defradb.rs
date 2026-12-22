---- MODULE RefreshActionVisibility ----
\* A refresh starts two actions. A failed second claim must leave the first
\* record alone. Explicit refresh publishes its outcome outside the view
\* transaction, so discarding the view transaction preserves an error record.
\* This models crates/database/db/src/view/builds.rs register_build_actions
\* and DB::run_view_builds, started by refresh_views_in_txn's commit.
CONSTANT BatchAtomic, OutsideStatement, ValidateBeforeClaim \* Switches for atomicity, visibility and admission.
VARIABLES phase, first, second \* The phase and both public action records.
vars == <<phase, first, second>> \* The state the model tracks.
Init == \* Start with a previous failure and another action already running.
  /\ phase = "idle" /\ first = "error" /\ second = "busy"
TryBatch == \* The second claim fails because another refresh owns it.
  /\ phase = "idle" /\ phase' = "claim failed" /\ UNCHANGED second
  /\ first' = IF BatchAtomic THEN first ELSE "busy" \* Never overwrite part of a batch.
StartExplicit == \* Explicit refresh starts and replaces the old failure.
  /\ phase = "idle" /\ phase' = "working" /\ UNCHANGED second
  /\ first' = IF OutsideStatement THEN "busy" ELSE first \* An outside reader sees the start.
Finish == \* A successful build removes the action before the caller commits.
  /\ phase = "working" /\ phase' = "success" /\ first' = "none" /\ UNCHANGED second
Fail == \* The caller may discard, but the failed action should still be visible.
  /\ phase = "working" /\ phase' = "discarded after failure" /\ UNCHANGED second
  /\ first' = IF OutsideStatement THEN "error" ELSE "busy" \* Status survives rollback.
RefuseSelection == \* A selector or authorization check refuses before any build.
  /\ phase = "idle" /\ phase' = "refused" /\ UNCHANGED second
  /\ first' = IF ValidateBeforeClaim THEN first ELSE "refusal" \* Never clobber the prior action for a refused request.
Next == TryBatch \/ StartExplicit \/ Finish \/ Fail \/ RefuseSelection \* The refresh choices.
Spec == Init /\ [][Next]_vars \* A caller can wait at each step.
INV_NoPartialStart == phase = "claim failed" => first = "error" \* Preserve the previous state.
INV_RefusalPreservesPrevious == phase = "refused" => first = "error" \* A request that never started owns no outcome.
INV_VisibleOutcome == \* An outside reader sees the operation's current state.
  /\ phase = "working" => first = "busy" \* Start precedes the build.
  /\ phase = "success" => first = "none" \* Success clears the record.
  /\ phase = "discarded after failure" => first = "error" \* Discard keeps the error.
====
