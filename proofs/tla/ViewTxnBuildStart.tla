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
\* started hands its build over again. A stop also ends the builds that were
\* running. Each of those has a durable batch, a note that says "this view's
\* action is mine", and the note outlives the process. No new build of the
\* view can be registered while the note is there. So a restart first settles
\* the notes the dead process left, and only then hands builds over: one
\* handed over too early is turned away, and nobody asks for it again.
\*
\* On a view-only peer a build is a switch instead: its action is listed
\* IN_PROGRESS while it waits for a peer, and no batch owns it. A refresh of
\* the view whose registration then fails must leave the switch's action as
\* the switch's, never mark it ERRORED while the switch still runs. A switch
\* runs because the node lacks a collection the view reads. The user can add
\* that collection while the switch waits, and the node can then stop and
\* restart: the restart must go on with the switch, not start a rebuild
\* nobody asked for. (A refresh, which does replace such a switch with a
\* rebuild, is ViewRoleChange.tla's to show.)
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
\*     running, not waiting to start, not a running switch and not ERRORED
\*     (INV_VisibleActionOwned);
\*   - a running switch's action is listed as ERRORED (INV_SwitchNotFailed);
\*   - a restart replaces a running switch with a rebuild (INV_SwitchKept).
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
\*                                                 DB::owed_view_builds at restart (Restart),
\*                                                 DB::build_views, which waits for the settling
\*                                                 before it registers a build (SettleFirst)
\*   crates/database/db/src/database/action/view_recovery/drive.rs
\*                                                 DB::settle_leftover_view_batches (Settle)
\*   crates/database/db/src/database/action/view_recovery.rs
\*                                                 check_view_action_available (TurnedAway)
\*   crates/database/db/src/database/action.rs     stage_view_refresh, stage_view_build_record
\*                                                 (the action record),
\*                                                 fail_unregistered_build_record (FailStart),
\*                                                 has_unstarted_build_record (Restart: a record
\*                                                 IN_PROGRESS, or one Settle marked interrupted),
\*                                                 is_switch_record (RefreshFails, and Restart's
\*                                                 KeepSwitch)
\*   crates/database/db/src/view/switch.rs          DB::start_view_switch (StartSwitch),
\*                                                 DB::split_by_role (held, in Start and StartSwitch),
\*                                                 DB::resumes_switch (Restart's KeepSwitch)
EXTENDS FiniteSets, Naturals

CONSTANTS
  Views,     \* the stored views the transaction can add or refresh
  StartAt,   \* "Commit": builds start once the transaction commits | "Statement" (bug): at the statement, inside it
  ActionAt,  \* "Commit": a build's action is written by the commit | "Statement" (bug): at the statement, outside it
  KeepAsks,  \* TRUE: the commit hands every build asked for to the node | FALSE (bug): it forgets them
  MarkFailed, \* TRUE: a build whose start fails is marked ERRORED | FALSE (bug): it stays IN_PROGRESS
  PickUp,    \* TRUE: a restart hands over committed builds nobody started | FALSE (bug): it forgets them
  MaxCrashes, \* how many times the process may stop, so it is not stopped forever
  GuardSwitch, \* TRUE: a failed registration leaves a switch's action alone | FALSE (bug): it marks it ERRORED
  KeepSwitch, \* TRUE: a restart leaves a running switch to go on | FALSE (bug): it hands its view over as a build
  SettleFirst \* TRUE: no build is registered before the dead process's batches are settled | FALSE (bug): it may be

\* The switches hold sensible values.
ASSUME StartAt \in {"Commit", "Statement"} /\ ActionAt \in {"Commit", "Statement"} /\ KeepAsks \in BOOLEAN
ASSUME MarkFailed \in BOOLEAN /\ PickUp \in BOOLEAN /\ MaxCrashes \in Nat /\ GuardSwitch \in BOOLEAN
ASSUME KeepSwitch \in BOOLEAN /\ SettleFirst \in BOOLEAN

VARIABLES
  tx,       \* the transaction: "open", "committed" or "discarded"
  asked,    \* the views its statements asked to build
  pending,  \* the builds a commit handed over, not started yet
  started,  \* the builds that have started; a stop ends those not completed
  done,     \* the builds that have completed
  actions,  \* the views whose build action is visible outside the transaction
  failed,   \* the views whose build failed to start, listed as ERRORED
  node,     \* the process: "up", or "down" between a stop and its restart
  crashes,  \* how many times the process has stopped
  switching, \* the views whose build is a running view-only switch
  held,     \* the views whose every source collection this node holds
  replaced, \* the views whose running switch a rebuild replaced
  dead      \* the views whose action a batch of a dead process still owns

\* Every variable, for stuttering and fairness.
vars == <<tx, asked, pending, started, done, actions, failed, node, crashes, switching, held, replaced, dead>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ tx \in {"open", "committed", "discarded"}     \* the transaction's state
  /\ asked \subseteq Views /\ pending \subseteq Views \* views asked for, and handed over
  /\ started \subseteq Views /\ done \subseteq started \* a build completes only once started
  /\ actions \subseteq Views                       \* visible action records
  /\ failed \subseteq Views                        \* builds listed as ERRORED
  /\ node \in {"up", "down"}                       \* the process runs or is stopped
  /\ crashes \in 0..MaxCrashes                    \* stops so far
  /\ switching \subseteq Views                     \* running switches
  /\ held \subseteq Views /\ replaced \subseteq Views \* views it can compute, and switches replaced
  /\ dead \subseteq Views                          \* views a dead process's batch owns

\* The transaction is open and nothing has been asked, built or recorded.
Init ==
  /\ tx = "open" /\ asked = {} /\ pending = {}     \* nothing asked or handed over
  /\ started = {} /\ done = {} /\ actions = {}     \* nothing built or recorded
  /\ failed = {} /\ node = "up" /\ crashes = 0     \* nothing failed, and the process runs
  /\ switching = {} /\ replaced = {}               \* no switch runs or was replaced
  /\ dead = {}                                     \* no process has died yet
  /\ held \in SUBSET Views                         \* the node may lack any view's sources

\* A statement of the open transaction, AddView or RefreshViews, asks for v to be built.
\* In the design it only records the request; under the bugs it starts the build, or
\* writes the action, right away.
Ask(v) ==
  /\ tx = "open" /\ v \notin asked                 \* the transaction is open, and v is new to it
  /\ asked' = asked \cup {v}                       \* v is asked for
  /\ started' = IF StartAt = "Statement" THEN started \cup {v} ELSE started \* bug: built at once
  /\ actions' = IF ActionAt = "Statement" THEN actions \cup {v} ELSE actions \* bug: recorded at once
  /\ UNCHANGED <<tx, pending, done, failed, node, crashes, switching, held, replaced, dead>> \* nothing else

\* The transaction commits: in the same commit it writes an action for every
\* build asked for, and hands those builds to the node (the bug forgets them).
Commit ==
  /\ tx = "open" /\ node = "up"                    \* it is open, in a running process
  /\ tx' = "committed"                             \* and now committed
  /\ pending' = IF KeepAsks THEN asked \ started ELSE {} \* the builds still to start
  /\ actions' = actions \cup (asked \ done)        \* every build asked for shows as an action
  /\ UNCHANGED <<asked, started, done, failed, node, crashes, switching, held, replaced, dead>> \* nothing is built by the commit itself

\* The transaction is discarded, or its commit fails: nothing it did stays.
Discard ==
  /\ tx = "open"                                   \* it is open
  /\ tx' = "discarded"                             \* and now gone
  /\ UNCHANGED <<asked, pending, started, done, actions, failed, node, crashes, switching, held, replaced, dead>> \* the design wrote nothing outside it

\* The user adds the source collection a view was missing.
AddSource(v) ==
  /\ node = "up" /\ v \notin held                  \* the process runs, and lacks v's source
  /\ held' = held \cup {v}                         \* now it holds it
  /\ UNCHANGED <<tx, asked, pending, started, done, actions, failed, node, crashes, switching, replaced, dead>> \* a running switch goes on

\* Whether the build of v can be registered now: in the design only once the
\* dead process's batches are settled, so none of them can own v.
Free(v) == IF SettleFirst THEN dead = {} ELSE v \notin dead

\* The node settles the batches the dead process left: their notes go, and
\* each of their builds can be registered again.
Settle ==
  /\ node = "up" /\ dead # {}                       \* the process runs, and a dead one left batches
  /\ dead' = {}                                    \* they own nothing any more
  /\ UNCHANGED <<tx, asked, pending, started, done, actions, failed, node, crashes, switching, held, replaced>> \* nothing else

\* The bug: a build is handed over while the dead process's batch still owns
\* the view's action. Registering it is refused, and it is not asked for again.
TurnedAway(v) ==
  /\ ~SettleFirst /\ node = "up"                    \* only under the bug, in a running process
  /\ v \in pending \cap dead                        \* v was handed over too early
  /\ pending' = pending \ {v}                      \* and is forgotten
  /\ UNCHANGED <<tx, asked, started, done, actions, failed, node, crashes, switching, held, replaced, dead>> \* its action stays

\* The node starts a build a commit or a restart handed it: a rebuild, since
\* it holds every collection the view reads. A switch still running for the
\* view is replaced by it.
Start(v) ==
  /\ Free(v)                                       \* no dead batch is in the way
  /\ node = "up" /\ v \in pending \cap held        \* the process runs, v was handed over, and it can compute v
  /\ pending' = pending \ {v}                      \* and is no longer waiting
  /\ started' = started \cup {v}                   \* it starts
  /\ switching' = switching \ {v}                  \* a switch of v runs no more
  /\ replaced' = replaced \cup (switching \cap {v}) \* and is remembered as replaced
  /\ UNCHANGED <<tx, asked, done, actions, failed, node, crashes, held, dead>> \* nothing else

\* Registering a build the node was handed fails, so it never starts. In the
\* design its action is marked ERRORED with the reason; under the bug the
\* action stays IN_PROGRESS with nobody to finish it.
FailStart(v) ==
  /\ Free(v)                                       \* no dead batch is in the way
  /\ node = "up" /\ v \in pending                  \* the process runs, and v was handed over
  /\ pending' = pending \ {v}                      \* it is no longer waiting
  /\ failed' = IF MarkFailed THEN failed \cup {v} ELSE failed \* the design lists it as ERRORED
  /\ UNCHANGED <<tx, asked, started, done, actions, node, crashes, switching, held, replaced, dead>> \* the action stays visible

\* On a view-only peer, a build the node was handed starts as a switch: it
\* runs no query and waits for a peer, its action listed IN_PROGRESS.
StartSwitch(v) ==
  /\ Free(v)                                       \* no dead batch is in the way
  /\ node = "up" /\ v \in pending \ held           \* the process runs, v was handed over, and it lacks a source of v
  /\ pending' = pending \ {v}                      \* it is no longer waiting
  /\ switching' = switching \cup {v}               \* it runs as a switch
  /\ UNCHANGED <<tx, asked, started, done, actions, failed, node, crashes, held, replaced, dead>> \* its action stays visible

\* A refresh of a view whose switch runs fails to register. The design marks
\* only the refresh's own build records, so the switch's action is left as
\* it is; under the bug the switch's action is marked ERRORED too, though the
\* switch goes on.
RefreshFails(v) ==
  /\ node = "up" /\ v \in switching               \* the process runs, and v's switch runs
  /\ failed' = IF GuardSwitch THEN failed ELSE failed \cup {v} \* the bug lists the switch as failed
  /\ UNCHANGED <<tx, asked, pending, started, done, actions, node, crashes, switching, held, replaced, dead>> \* nothing else

\* The switch completes (its pull is admitted), and its action goes.
CompleteSwitch(v) ==
  /\ node = "up" /\ v \in switching               \* the process runs, and so does the switch
  /\ switching' = switching \ {v}                  \* and is over
  /\ started' = started \cup {v}                   \* the view's build has run
  /\ done' = done \cup {v}                         \* and completed
  /\ actions' = actions \ {v}                      \* its action record is cleared
  /\ UNCHANGED <<tx, asked, pending, failed, node, crashes, held, replaced, dead>> \* nothing else

\* The process stops: the builds it was handed in memory are lost, and so are
\* the ones it was running. Each of those leaves its durable batch behind.
Crash ==
  /\ node = "up" /\ crashes < MaxCrashes          \* the process runs and may still stop
  /\ node' = "down"                               \* it stops
  /\ crashes' = crashes + 1                       \* one more stop
  /\ pending' = {}                                \* every handed-over build is forgotten
  /\ started' = done                              \* no build runs any more
  /\ dead' = dead \cup (started \ done)            \* the running ones leave their batches
  /\ UNCHANGED <<tx, asked, done, actions, failed, switching, held, replaced>> \* the rest is durable

\* The process restarts. In the design it reads which committed actions no
\* build completed or runs and that are not ERRORED, the interrupted builds'
\* among them, and hands those builds over again;
\* under one bug it hands over nothing. A running switch has such an action
\* too: the design leaves it out, and it goes on as the switch it was; under
\* the other bug its view is handed over as a build, whose role is then
\* decided afresh.
Restart ==
  /\ node = "down"                                \* the process is stopped
  /\ node' = "up"                                 \* it runs again
  /\ pending' = IF PickUp                          \* builds owed again
                 THEN actions \ (started \cup failed \cup (IF KeepSwitch THEN switching ELSE {})) \* a switch resumes on its own
                 ELSE {}                           \* the bug forgets them all
  /\ UNCHANGED <<tx, asked, started, done, actions, failed, crashes, switching, held, replaced, dead>> \* nothing else

\* A running build completes, and its action goes.
Complete(v) ==
  /\ node = "up" /\ v \in started \ done          \* the process runs, and so does the build
  /\ done' = done \cup {v}                         \* it completes
  /\ actions' = actions \ {v}                      \* its action record is cleared
  /\ UNCHANGED <<tx, asked, pending, started, failed, node, crashes, switching, held, replaced, dead>> \* nothing else

\* Every step the system can take.
Next ==
  \/ \E v \in Views : Ask(v) \/ Start(v) \/ FailStart(v) \/ Complete(v)
  \/ \E v \in Views : StartSwitch(v) \/ RefreshFails(v) \/ CompleteSwitch(v) \/ AddSource(v)
  \/ \E v \in Views : TurnedAway(v)
  \/ Commit \/ Discard \/ Crash \/ Restart \/ Settle

\* The node starts every build it is handed, as a rebuild or a switch, and
\* runs it, and a stopped process restarts; the user's statements, commit and discard, a failed start and a
\* stop are not forced.
Fairness ==
  /\ \A v \in Views : WF_vars(Start(v) \/ StartSwitch(v)) \* a build handed over starts, in either role
  /\ \A v \in Views : WF_vars(Complete(v))         \* a running build completes
  /\ \A v \in Views : WF_vars(CompleteSwitch(v))              \* a running switch completes
  /\ WF_vars(Restart)                                           \* a stop is followed by a restart
  /\ WF_vars(Settle)                                            \* and the dead process's batches are settled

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
  node = "up" => actions \subseteq ((started \ done) \cup pending \cup switching \cup failed)

\* A running switch's action is never listed as ERRORED while the switch runs.
INV_SwitchNotFailed == switching \cap failed = {}

\* No rebuild ever replaces a running switch: nobody refreshes in this model,
\* so only a restart could.
INV_SwitchKept == replaced = {}

\* Once the transaction commits, every view it asked for is eventually built
\* or listed as failed, across a stop and restart too.
PROP_CommittedBuilds == (tx = "committed") ~> (asked \subseteq (done \cup failed))
====
