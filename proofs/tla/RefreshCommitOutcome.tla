---- MODULE RefreshCommitOutcome ----
\* A refresh action has a durable IN_PROGRESS record. Its cache replacement and
\* record clearing commit together. If the commit lands but the answer is lost,
\* an outside reader cannot know which happened, so the action must not be
\* rewritten as ERRORED. A refused commit is known not to have landed, and the
\* caller may record ERRORED.
\* This models DB::refresh_views_as in crates/database/db/src/view/ops.rs and
\* commit_may_have_landed in the same file.
CONSTANT IndeterminateMarksFailed \* The red switch: write ERRORED after an unknown commit.
VARIABLES commit, action \* The refresh transaction outcome and the public action record.
vars == <<commit, action>> \* These are all the tracked values.
Init == \* The refresh is running with its start record public.
  /\ commit = "running" \* The transaction has not answered yet.
  /\ action = "in_progress" \* The start record is visible.
CommitLanded == \* The commit lands, but its answer may be lost.
  /\ commit = "running" \* Only the running refresh can commit.
  /\ commit' = "unknown" \* The caller receives an indeterminate result.
  /\ action' = IF IndeterminateMarksFailed THEN "error" ELSE "none" \* The fixed path leaves it untouched; the commit may have cleared it.
CommitRefused == \* The commit is refused before it lands.
  /\ commit = "running" \* Only the running refresh can be refused.
  /\ commit' = "refused" \* The caller receives a known failure.
  /\ action' = "error" \* The failed action is visible.
Next == CommitLanded \/ CommitRefused \/ UNCHANGED vars \* The refresh may also wait.
Spec == Init /\ [][Next]_vars \* Start running and take only the listed steps.
INV_UnknownNotError == commit = "unknown" => action /= "error" \* Unknown outcomes are never rewritten as failures.
INV_RefusedIsError == commit = "refused" => action = "error" \* Known refusals retain an error record.
====
