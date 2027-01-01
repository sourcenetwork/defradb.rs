---- MODULE ViewOwedBuilds ----
\* The story. One commit can leave several stored views owing a build: a patch that
\* gives a source collection a new version changes every view over it, and a node that
\* opens again may find builds that its last run left unfinished. The node builds them
\* one after another, and each build ends with that view alone switching to its new
\* output.
\*
\* What can go wrong: one view's build fails every time (its lens rejects a document,
\* say). The user asked for nothing that ties the views together, so the failure is that
\* view's own.
\*
\* What must never happen: every build has ended, and a view whose own build works still
\* serves its old output because another view's build failed (INV_WorkingViewsServed).
\*
\* The views of one AddView or RefreshViews do switch together, or none does: that is
\* ViewBuildBatch, and a view built here is a batch of its own there.
\*
\* Code it models:
\*   crates/database/db/src/view/builds.rs  DB::build_owed_views_after (the loop over the
\*                                          owed views: Build, BuildFails), DB::build_views
EXTENDS FiniteSets

CONSTANTS
  Views,   \* the views that owe a build
  Broken,  \* those whose build fails every time
  Batches  \* "Each": every view is a batch of its own | "One" (bug): all owed views are one batch

\* The broken views are some of the views.
ASSUME Broken \subseteq Views
\* One of the two ways to build them.
ASSUME Batches \in {"Each", "One"}

VARIABLES
  waiting,  \* the views whose build has not ended yet
  served    \* the views that serve their new output

\* Every value a step may change.
vars == <<waiting, served>>

\* Both variables are sets of views.
TypeOK == waiting \subseteq Views /\ served \subseteq Views

\* Every view owes its build, and none serves its new output.
Init == waiting = Views /\ served = {}

\* One view's build works, and that view switches.
Build(v) ==
  \* Views are built one by one, and this one can be built.
  /\ Batches = "Each" /\ v \in waiting \ Broken
  \* Its build is over, and it serves its new output.
  /\ waiting' = waiting \ {v} /\ served' = served \cup {v}

\* One view's build fails, and the next view's turn comes.
BuildFails(v) ==
  \* This view cannot be built.
  /\ Batches = "Each" /\ v \in waiting \cap Broken
  \* Its build is over, and it serves what it served.
  /\ waiting' = waiting \ {v} /\ served' = served

\* The bug: one batch builds them all, and it switches all of them or none.
BuildTogether ==
  \* The batch has not run yet.
  /\ Batches = "One" /\ waiting # {}
  \* Every build ends at once, and one broken view keeps all the others back.
  /\ waiting' = {} /\ served' = IF Broken = {} THEN Views ELSE {}

\* Any one of the steps above.
Next == BuildTogether \/ \E v \in Views : Build(v) \/ BuildFails(v)

\* Start as Init says, take only those steps, and never stop while a step is possible.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Once every build has ended, each view whose build works serves its new output, and no other does.
INV_WorkingViewsServed == waiting = {} => served = Views \ Broken
\* Every build ends.
PROP_AllEnd == <>(waiting = {})
====
