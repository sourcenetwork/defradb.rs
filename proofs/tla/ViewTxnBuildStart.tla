---- MODULE ViewTxnBuildStart ----
\* The story. A user opens an explicit transaction and, inside it, adds or
\* refreshes stored views (AddView, RefreshViews): each statement asks for a
\* view to be built. The transaction then commits, or is discarded (a commit
\* that fails ends the same way). After a commit, the node starts each build
\* it was asked for and runs it to the end, a page per transaction of its own;
\* each build shows as an action from the moment it is asked for in a
\* committed transaction until it completes.
\*
\* Why: a build inside the caller's transaction would hold the whole view in
\* that one transaction, and regolith refuses a commit that logs more than
\* 1 GiB, so a large view could never be built. Building after the commit
\* keeps every transaction a page in size.
\*
\* What must never happen:
\*   - a build starts while the transaction that asked for it is still open,
\*     so the transaction would read output it built (INV_NoBuildInTxn);
\*   - a discarded transaction leaves a build or an action behind
\*     (INV_DiscardLeavesNothing);
\*   - an action is visible before the transaction that asked for it commits
\*     (INV_ActionOnlyCommitted).
\* What must happen: once the transaction commits, every view it asked for
\* is built (PROP_CommittedBuilds).
\*
\* An autocommit AddView or RefreshViews is a transaction of one statement that
\* commits at once, so it is a behaviour of this model too.
\*
\* Code it models:
\*   crates/database/db/src/txn/registry/views.rs  refresh_views_in_txn, add_view_attempt,
\*                                                 stage_build_records (they write the build
\*                                                 records and what to build at commit)
\*   crates/database/db/src/view/builds.rs          DB::build_views_on_commit (the commit's callback
\*                                                 hands the builds to the node), DB::build_views,
\*                                                 DB::run_view_builds (the action and the build)
\*   crates/database/db/src/database/action.rs     stage_view_refresh, stage_view_build_record
\*                                                 (the action record)
EXTENDS FiniteSets

CONSTANTS
  Views,     \* the stored views the transaction can add or refresh
  StartAt,   \* "Commit": builds start once the transaction commits | "Statement" (bug): at the statement, inside it
  ActionAt,  \* "Commit": a build's action is written by the commit | "Statement" (bug): at the statement, outside it
  KeepAsks   \* TRUE: the commit hands every build asked for to the node | FALSE (bug): it forgets them

\* The switches hold sensible values.
ASSUME StartAt \in {"Commit", "Statement"} /\ ActionAt \in {"Commit", "Statement"} /\ KeepAsks \in BOOLEAN

VARIABLES
  tx,       \* the transaction: "open", "committed" or "discarded"
  asked,    \* the views its statements asked to build
  pending,  \* the builds a commit handed over, not started yet
  started,  \* the builds that have started
  done,     \* the builds that have completed
  actions   \* the views whose build action is visible outside the transaction

\* Every variable, for stuttering and fairness.
vars == <<tx, asked, pending, started, done, actions>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ tx \in {"open", "committed", "discarded"}     \* the transaction's state
  /\ asked \subseteq Views /\ pending \subseteq Views \* views asked for, and handed over
  /\ started \subseteq Views /\ done \subseteq started \* a build completes only once started
  /\ actions \subseteq Views                       \* visible action records

\* The transaction is open and nothing has been asked, built or recorded.
Init == tx = "open" /\ asked = {} /\ pending = {} /\ started = {} /\ done = {} /\ actions = {}

\* A statement of the open transaction, AddView or RefreshViews, asks for v to be built.
\* In the design it only records the request; under the bugs it starts the build, or
\* writes the action, right away.
Ask(v) ==
  /\ tx = "open" /\ v \notin asked                 \* the transaction is open, and v is new to it
  /\ asked' = asked \cup {v}                       \* v is asked for
  /\ started' = IF StartAt = "Statement" THEN started \cup {v} ELSE started \* bug: built at once
  /\ actions' = IF ActionAt = "Statement" THEN actions \cup {v} ELSE actions \* bug: recorded at once
  /\ UNCHANGED <<tx, pending, done>>               \* nothing else

\* The transaction commits: in the same commit it writes an action for every
\* build asked for, and hands those builds to the node (the bug forgets them).
Commit ==
  /\ tx = "open"                                   \* it is open
  /\ tx' = "committed"                             \* and now committed
  /\ pending' = IF KeepAsks THEN asked \ started ELSE {} \* the builds still to start
  /\ actions' = actions \cup (asked \ done)        \* every build asked for shows as an action
  /\ UNCHANGED <<asked, started, done>>            \* nothing is built by the commit itself

\* The transaction is discarded, or its commit fails: nothing it did stays.
Discard ==
  /\ tx = "open"                                   \* it is open
  /\ tx' = "discarded"                             \* and now gone
  /\ UNCHANGED <<asked, pending, started, done, actions>> \* the design wrote nothing outside it

\* The node starts a build a commit handed it.
Start(v) ==
  /\ v \in pending                                 \* it was handed over
  /\ pending' = pending \ {v}                      \* and is no longer waiting
  /\ started' = started \cup {v}                   \* it starts
  /\ UNCHANGED <<tx, asked, done, actions>>        \* nothing else

\* A running build completes, and its action goes.
Complete(v) ==
  /\ v \in started \ done                          \* it is running
  /\ done' = done \cup {v}                         \* it completes
  /\ actions' = actions \ {v}                      \* its action record is cleared
  /\ UNCHANGED <<tx, asked, pending, started>>     \* nothing else

\* Every step the system can take.
Next ==
  \/ \E v \in Views : Ask(v) \/ Start(v) \/ Complete(v)
  \/ Commit \/ Discard

\* The node starts and runs every build it is handed; the user's statements,
\* commit and discard are not forced.
Fairness == \A v \in Views : WF_vars(Start(v)) /\ WF_vars(Complete(v))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* While the transaction is open, no build it asked for has started, so it reads none.
INV_NoBuildInTxn == tx = "open" => started = {}

\* A discarded transaction leaves no build and no action behind.
INV_DiscardLeavesNothing == tx = "discarded" => (started = {} /\ actions = {})

\* An action is visible only once the transaction that asked for it has committed.
INV_ActionOnlyCommitted == actions # {} => tx = "committed"

\* Once the transaction commits, every view it asked for is eventually built.
PROP_CommittedBuilds == (tx = "committed") ~> (asked \subseteq done)
====
