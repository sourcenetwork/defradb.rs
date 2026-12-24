---- MODULE ViewTxnBuildStart ----
\* The story. A user opens an explicit transaction and, inside it, adds or
\* refreshes stored views (AddView, RefreshViews): each statement asks for a
\* view to be built. The transaction then commits, or is discarded (a commit
\* that fails ends the same way). After a commit, the node starts each build
\* it was asked for and runs it to the end, a page per transaction of its own;
\* each build shows as an action from the moment it is asked for in a
\* committed transaction until it completes.
\*
\* Two things can go wrong after the commit. Registering a build can fail
\* (allocating its batch, a storage error, a recovery batch in the way): the
\* build never starts, so its action must not stay IN_PROGRESS with nobody
\* running it; it is marked ERRORED with its reason instead. And the process
\* can stop between the commit and the start, losing the builds it was
\* handed in memory: at the restart, a committed action that no build
\* started hands its build over again.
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
\*     (INV_ActionOnlyCommitted);
\*   - while the node runs, a visible action has nobody behind it: it is not
\*     running, not waiting to start and not ERRORED (INV_VisibleActionOwned).
\* What must happen: once the transaction commits, every view it asked for
\* is built or its failure is listed, even across a stop and restart
\* (PROP_CommittedBuilds).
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
\*                                                 DB::run_view_builds (the action and the build),
\*                                                 DB::fail_unregistered_builds (FailStart),
\*                                                 DB::owed_view_builds at restart (Restart)
\*   crates/database/db/src/database/action.rs     stage_view_refresh, stage_view_build_record
\*                                                 (the action record),
\*                                                 fail_unregistered_build_record (FailStart),
\*                                                 has_unstarted_build_record (Restart)
EXTENDS FiniteSets, Naturals

CONSTANTS
  Views,     \* the stored views the transaction can add or refresh
  StartAt,   \* "Commit": builds start once the transaction commits | "Statement" (bug): at the statement, inside it
  ActionAt,  \* "Commit": a build's action is written by the commit | "Statement" (bug): at the statement, outside it
  KeepAsks,  \* TRUE: the commit hands every build asked for to the node | FALSE (bug): it forgets them
  MarkFailed, \* TRUE: a build whose start fails is marked ERRORED | FALSE (bug): it stays IN_PROGRESS
  PickUp,    \* TRUE: a restart hands over committed builds nobody started | FALSE (bug): it forgets them
  MaxCrashes \* how many times the process may stop, so it is not stopped forever

\* The switches hold sensible values.
ASSUME StartAt \in {"Commit", "Statement"} /\ ActionAt \in {"Commit", "Statement"} /\ KeepAsks \in BOOLEAN
ASSUME MarkFailed \in BOOLEAN /\ PickUp \in BOOLEAN /\ MaxCrashes \in Nat

VARIABLES
  tx,       \* the transaction: "open", "committed" or "discarded"
  asked,    \* the views its statements asked to build
  pending,  \* the builds a commit handed over, not started yet
  started,  \* the builds that have started
  done,     \* the builds that have completed
  actions,  \* the views whose build action is visible outside the transaction
  failed,   \* the views whose build failed to start, listed as ERRORED
  node,     \* the process: "up", or "down" between a stop and its restart
  crashes   \* how many times the process has stopped

\* Every variable, for stuttering and fairness.
vars == <<tx, asked, pending, started, done, actions, failed, node, crashes>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ tx \in {"open", "committed", "discarded"}     \* the transaction's state
  /\ asked \subseteq Views /\ pending \subseteq Views \* views asked for, and handed over
  /\ started \subseteq Views /\ done \subseteq started \* a build completes only once started
  /\ actions \subseteq Views                       \* visible action records
  /\ failed \subseteq Views                        \* builds listed as ERRORED
  /\ node \in {"up", "down"}                       \* the process runs or is stopped
  /\ crashes \in 0..MaxCrashes                    \* stops so far

\* The transaction is open and nothing has been asked, built or recorded.
Init ==
  /\ tx = "open" /\ asked = {} /\ pending = {}     \* nothing asked or handed over
  /\ started = {} /\ done = {} /\ actions = {}     \* nothing built or recorded
  /\ failed = {} /\ node = "up" /\ crashes = 0     \* nothing failed, and the process runs

\* A statement of the open transaction, AddView or RefreshViews, asks for v to be built.
\* In the design it only records the request; under the bugs it starts the build, or
\* writes the action, right away.
Ask(v) ==
  /\ tx = "open" /\ v \notin asked                 \* the transaction is open, and v is new to it
  /\ asked' = asked \cup {v}                       \* v is asked for
  /\ started' = IF StartAt = "Statement" THEN started \cup {v} ELSE started \* bug: built at once
  /\ actions' = IF ActionAt = "Statement" THEN actions \cup {v} ELSE actions \* bug: recorded at once
  /\ UNCHANGED <<tx, pending, done, failed, node, crashes>> \* nothing else

\* The transaction commits: in the same commit it writes an action for every
\* build asked for, and hands those builds to the node (the bug forgets them).
Commit ==
  /\ tx = "open" /\ node = "up"                    \* it is open, in a running process
  /\ tx' = "committed"                             \* and now committed
  /\ pending' = IF KeepAsks THEN asked \ started ELSE {} \* the builds still to start
  /\ actions' = actions \cup (asked \ done)        \* every build asked for shows as an action
  /\ UNCHANGED <<asked, started, done, failed, node, crashes>> \* nothing is built by the commit itself

\* The transaction is discarded, or its commit fails: nothing it did stays.
Discard ==
  /\ tx = "open"                                   \* it is open
  /\ tx' = "discarded"                             \* and now gone
  /\ UNCHANGED <<asked, pending, started, done, actions, failed, node, crashes>> \* the design wrote nothing outside it

\* The node starts a build a commit handed it.
Start(v) ==
  /\ node = "up" /\ v \in pending                  \* the process runs, and v was handed over
  /\ pending' = pending \ {v}                      \* and is no longer waiting
  /\ started' = started \cup {v}                   \* it starts
  /\ UNCHANGED <<tx, asked, done, actions, failed, node, crashes>> \* nothing else

\* Registering a build the node was handed fails, so it never starts. In the
\* design its action is marked ERRORED with the reason; under the bug the
\* action stays IN_PROGRESS with nobody to finish it.
FailStart(v) ==
  /\ node = "up" /\ v \in pending                  \* the process runs, and v was handed over
  /\ pending' = pending \ {v}                      \* it is no longer waiting
  /\ failed' = IF MarkFailed THEN failed \cup {v} ELSE failed \* the design lists it as ERRORED
  /\ UNCHANGED <<tx, asked, started, done, actions, node, crashes>> \* the action stays visible

\* The process stops: the builds it was handed in memory are lost. A build
\* already started is owned by a durable batch that recovery resumes, so it
\* is not lost here.
Crash ==
  /\ node = "up" /\ crashes < MaxCrashes          \* the process runs and may still stop
  /\ node' = "down"                               \* it stops
  /\ crashes' = crashes + 1                       \* one more stop
  /\ pending' = {}                                \* every handed-over build is forgotten
  /\ UNCHANGED <<tx, asked, started, done, actions, failed>> \* durable state stays

\* The process restarts. In the design it reads which committed actions no
\* build started and that are not ERRORED, and hands those builds over again;
\* under the bug it hands over nothing.
Restart ==
  /\ node = "down"                                \* the process is stopped
  /\ node' = "up"                                 \* it runs again
  /\ pending' = IF PickUp THEN actions \ (started \cup failed) ELSE {} \* builds owed again
  /\ UNCHANGED <<tx, asked, started, done, actions, failed, crashes>> \* nothing else

\* A running build completes, and its action goes.
Complete(v) ==
  /\ v \in started \ done                          \* it is running
  /\ done' = done \cup {v}                         \* it completes
  /\ actions' = actions \ {v}                      \* its action record is cleared
  /\ UNCHANGED <<tx, asked, pending, started, failed, node, crashes>> \* nothing else

\* Every step the system can take.
Next ==
  \/ \E v \in Views : Ask(v) \/ Start(v) \/ FailStart(v) \/ Complete(v)
  \/ Commit \/ Discard \/ Crash \/ Restart

\* The node starts and runs every build it is handed, and a stopped process
\* restarts; the user's statements, commit and discard, a failed start and a
\* stop are not forced.
Fairness ==
  /\ \A v \in Views : WF_vars(Start(v)) /\ WF_vars(Complete(v)) \* builds start and complete
  /\ WF_vars(Restart)                                           \* a stop is followed by a restart

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* While the transaction is open, no build it asked for has started, so it reads none.
INV_NoBuildInTxn == tx = "open" => started = {}

\* A discarded transaction leaves no build and no action behind.
INV_DiscardLeavesNothing == tx = "discarded" => (started = {} /\ actions = {})

\* An action is visible only once the transaction that asked for it has committed.
INV_ActionOnlyCommitted == actions # {} => tx = "committed"

\* While the process runs, every visible action is running, waiting to start
\* or ERRORED: none is left IN_PROGRESS with nobody behind it.
INV_VisibleActionOwned ==
  node = "up" => actions \subseteq ((started \ done) \cup pending \cup failed)

\* Once the transaction commits, every view it asked for is eventually built
\* or listed as failed, across a stop and restart too.
PROP_CommittedBuilds == (tx = "committed") ~> (asked \subseteq (done \cup failed))
====
