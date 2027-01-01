---- MODULE ViewBuildBatch ----
\* The story. One AddView or RefreshViews can build several views at once. The
\* node marks every view of the batch as "being built" in one transaction, fills
\* each view's new output one view after another, and then switches every view to
\* its new output in one last transaction. So the views switch together or none does.
\*
\* What can go wrong: filling one view fails (its source collection was removed,
\* say), or the last transaction fails. Then the batch is over, and every view it
\* had marked must lose its mark. While the batch runs, someone else may also
\* replace one view's build with another of their own.
\*
\* What must never happen:
\*   - the batch has ended and a view is still marked as built by it, so the node
\*     thinks a build runs that nothing runs, and starts none (INV_NoneLeftBuilding);
\*   - ending a failed batch wipes the mark of somebody else's build (INV_OthersKept);
\*   - some views of the batch switch and others do not (INV_SwitchTogether).
\*
\* The process stopping in the middle is not modeled here: at a restart every
\* mark owes a build again (ViewGeneration's owes_build, ViewTxnBuildStart's
\* Restart).
\*
\* Code it models:
\*   crates/database/db/src/view/paged.rs          DB::paged_refresh, DB::run_builds,
\*                                                 DB::start_builds (Start), DB::fill_generation
\*                                                 (Fill, FillFails), DB::switch_builds (Switch,
\*                                                 SwitchFails), DB::fail_builds (EndFailed)
\*   crates/database/views/src/generation/build.rs start_build, complete_build, fail_build
EXTENDS FiniteSets

CONSTANTS
  Views,       \* the views the batch builds
  EndWhich,    \* "All": a failed batch ends every build it started | "FailedOnly" (bug): only the one whose fill failed
  EndOnSwitch, \* TRUE: a failed switch ends the batch's builds too | FALSE (bug): it leaves them
  CheckOwner   \* TRUE: ending a build leaves a replacement alone | FALSE (bug): it clears whatever is marked

VARIABLES
  phase,    \* where the batch is: "idle", "filling", "failed", "switched" or "ended"
  mark,     \* who builds each view: "none", "ours" (this batch) or "other"
  filled,   \* the views whose output is completely written
  broken,   \* the views whose fill failed
  served,   \* the views that serve this batch's output
  replaced  \* the views whose build somebody else replaced

\* Every value a step may change.
vars == <<phase, mark, filled, broken, served, replaced>>

\* Every variable holds a value of its kind.
TypeOK ==
  \* The batch is in one of its five places.
  /\ phase \in {"idle", "filling", "failed", "switched", "ended"}
  \* Each view has one mark.
  /\ mark \in [Views -> {"none", "ours", "other"}]
  \* The rest are sets of views.
  /\ filled \subseteq Views /\ broken \subseteq Views /\ served \subseteq Views /\ replaced \subseteq Views

\* Nothing is marked, written, failed, served or replaced yet.
Init ==
  \* The batch has not begun.
  /\ phase = "idle"
  \* No view is being built.
  /\ mark = [v \in Views |-> "none"]
  \* Every set is empty.
  /\ filled = {} /\ broken = {} /\ served = {} /\ replaced = {}

\* One transaction marks every view of the batch.
Start ==
  \* It is the first step.
  /\ phase = "idle" /\ phase' = "filling"
  \* All views get the batch's mark together.
  /\ mark' = [v \in Views |-> "ours"]
  \* Nothing is written yet.
  /\ UNCHANGED <<filled, broken, served, replaced>>

\* One view's output is completely written.
Fill(v) ==
  \* The batch is filling, this view is not done, and its build is still the batch's.
  /\ phase = "filling" /\ v \notin filled /\ mark[v] = "ours"
  \* It is done now.
  /\ filled' = filled \cup {v}
  \* No mark changes.
  /\ UNCHANGED <<phase, mark, broken, served, replaced>>

\* One view's fill fails, by an error of its own or because its build was replaced.
FillFails(v) ==
  \* The batch stops at the first failure.
  /\ phase = "filling" /\ v \notin filled /\ phase' = "failed"
  \* Remember which view failed.
  /\ broken' = {v}
  \* The marks are still there: ending the builds is the next step.
  /\ UNCHANGED <<mark, filled, served, replaced>>

\* Somebody else starts a build of one view, which replaces the batch's.
Replace(v) ==
  \* Only while the batch holds the view, and only once per view.
  /\ mark[v] = "ours" /\ v \notin replaced
  \* The view is theirs now.
  /\ mark' = [mark EXCEPT ![v] = "other"] /\ replaced' = replaced \cup {v}
  \* The batch does not know yet.
  /\ UNCHANGED <<phase, filled, broken, served>>

\* One transaction switches every view to its new output.
Switch ==
  \* Every view is written, and every build is still the batch's.
  /\ phase = "filling" /\ filled = Views /\ \A v \in Views : mark[v] = "ours"
  \* All views serve the new output, and their marks clear with the switch.
  /\ phase' = "switched" /\ served' = Views /\ mark' = [v \in Views |-> "none"]
  \* Nothing else changes.
  /\ UNCHANGED <<filled, broken, replaced>>

\* The switch fails: a storage error, or one view's build was replaced.
SwitchFails ==
  \* It was the last step, and nothing it wrote stays.
  /\ phase = "filling" /\ filled = Views
  \* The bug ends the batch here and forgets the marks.
  /\ phase' = IF EndOnSwitch THEN "failed" ELSE "ended"
  \* The transaction rolled back whole.
  /\ UNCHANGED <<mark, filled, broken, served, replaced>>

\* The views whose mark a failed batch clears.
Ending == IF EndWhich = "All" \/ broken = {} THEN Views ELSE broken

\* One transaction ends the builds of a failed batch.
EndFailed ==
  \* It follows a failure.
  /\ phase = "failed" /\ phase' = "ended"
  \* A mark is cleared only if it is the batch's, unless the check is missing.
  /\ mark' = [v \in Views |-> IF v \in Ending /\ (mark[v] = "ours" \/ ~CheckOwner) THEN "none" ELSE mark[v]]
  \* No output changes.
  /\ UNCHANGED <<filled, broken, served, replaced>>

\* Any one of the steps above.
Next == Start \/ Switch \/ SwitchFails \/ EndFailed \/ \E v \in Views : Fill(v) \/ FillFails(v) \/ Replace(v)

\* Start empty and take only those steps.
Spec == Init /\ [][Next]_vars

\* Once the batch is over, no view is marked as built by it.
INV_NoneLeftBuilding == phase \in {"switched", "ended"} => \A v \in Views : mark[v] # "ours"
\* A build somebody else started keeps its mark.
INV_OthersKept == \A v \in replaced : mark[v] = "other"
\* The views of a batch switch together or not at all.
INV_SwitchTogether == served \in {{}, Views}
====
