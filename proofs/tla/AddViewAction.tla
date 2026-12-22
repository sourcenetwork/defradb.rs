---- MODULE AddViewAction ----
\* A view builder claims its refresh action after staging the definition.
\* Attempts may restart for a conflict or external input. Only the commit
\* that makes the view visible may announce the completed refresh.
\* This models DbTransactionRegistry::add_view_collections and add_view_attempt
\* in crates/database/db/src/txn/registry/views.rs.
EXTENDS Naturals \* Count starts and completions.
CONSTANTS ReuseClaim, WaitForCommit \* Disable each guard in its red run.
VARIABLES phase, started, completed, visible \* Track the request and public outcomes.
vars == <<phase, started, completed, visible>> \* These are all the tracked values.
Init == \* No view or action exists before the request starts.
  /\ phase = "staged" /\ started = 0 /\ completed = 0 /\ visible = FALSE \* The definition is ready to claim, but nothing is visible.
Claim == \* After staging the definition, register the refresh once.
  /\ phase = "staged" /\ phase' = "building" \* The builder takes the claim only from the staged state.
  /\ started' = 1 /\ UNCHANGED <<completed, visible>> \* The registration publishes the first start and leaves the view untouched.
Build == \* A build stages completion for the same transaction as the cache.
  /\ phase = "building" /\ phase' = "built" \* The cache is ready in this attempt.
  /\ completed' = IF WaitForCommit THEN completed ELSE completed + 1 \* The early-publication bug announces completion as soon as the cache is built.
  /\ UNCHANGED <<started, visible>> \* Building never adds a claim or makes the uncommitted view visible.
Retry == \* A rejected attempt returns to the builder with the same lease.
  /\ phase = "built" /\ phase' = "building" \* A rejected build goes back to the building state.
  /\ started < 2 /\ started' = IF ReuseClaim THEN started ELSE started + 1 \* The duplicate-registration bug adds a start. Two starts suffice to show it.
  /\ UNCHANGED <<completed, visible>> \* A rejected attempt cannot change durable visibility or take back a sent event.
Commit == \* The durable view and cache allow the completion event to go out.
  /\ phase = "built" /\ phase' = "committed" \* Only a built attempt can commit.
  /\ visible' = TRUE \* The commit makes the view visible.
  /\ completed' = IF WaitForCommit THEN completed + 1 ELSE completed \* The fixed path announces completion here. The early path already sent it.
  /\ UNCHANGED started \* Committing needs no new claim.
Fail == \* A final error can leave an error record, but cannot complete the action.
  /\ phase \in {"building", "built"} /\ phase' = "failed" \* An attempt can fail before or after building its cache.
  /\ UNCHANGED <<started, completed, visible>> \* Failure changes no event count and publishes no view.
Next == Claim \/ Build \/ Retry \/ Commit \/ Fail \/ UNCHANGED vars \* A request may also wait.
Spec == Init /\ [][Next]_vars \* Start fresh and take only the listed steps.
\* A retry never registers a second action.
INV_OneClaim == started <= 1 \* At most one start is observable.
\* The view has exactly one completion if it committed and none otherwise.
INV_CommitCompletion == completed = IF visible THEN 1 ELSE 0 \* Visibility comes from commit.
====
