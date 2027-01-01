---- MODULE ViewSwitchRefusal ----
\* The story. A node that lacks a view's sources (a view-only peer) switches to
\* a new definition of the view by pulling its output from another node. This
\* node's own definitions may say the view does not sync: a source has a policy
\* here, or the definition's scope is not one that syncs yet. A loop at the
\* network edge runs the switch. Each round it asks the database whether the
\* view is refused. If so it pulls nothing, lists why, and waits; if not, it
\* pulls, lists how far it got, and waits when the pull did not finish.
\*
\* Who acts: the user, whose definition changes make the view refused or let it
\* sync again; the database, which wakes the loop after each such change; and
\* the loop itself, which on that wake looks again and goes back to its wait
\* when the answer is the one it had, so an unrelated change costs no pull.
\*
\* What can go wrong: a round pulls though the view is refused here; the loop
\* sleeps through a change and lists an old reason until its wait ends, also when
\* two changes undo each other and only the loop saw what was between; or the
\* loop trusts what it remembers listing, though a pull listed something since.
\*
\* What must never happen: a pull starts from a look that found the view refused
\* (INV_NoRefusedPull), or a loop with nothing left to wake it lists a refusal
\* that no longer holds, or misses one that does (INV_ListedFollows), or a
\* waiting loop lists the progress of a pull that ended (INV_ListedAsMeant).
\*
\* Code it models:
\*   crates/database/db/src/view/switch_run.rs        DB::view_switch_refusal (Look)
\*   crates/database/db/src/view/switch_run.rs        DB::set_view_switch_status (the listing, which
\*                                                    compares with what is stored)
\*   crates/database/db/src/view/switch.rs            DB::start_view_switch (Init: the first reason)
\*   crates/database/db/src/view/sync_eligibility.rs  DB::observe_view_sync (Observe)
\*   crates/surfaces/p2p-adapter/src/view_pull/switch.rs SwitchPull (Look, Page, Fail, Wake, Expire)
EXTENDS Naturals

CONSTANTS
  Changes,  \* how many times a definition change may flip the answer
  Check,    \* "On": a round looks before it pulls | "Off" (bug): it pulls whatever the answer
  WakeUp,   \* "Every": each change wakes the loop | "OnDifference" (bug): only one after which the
            \* database finds another answer than at its last look | "Off" (bug): none does
  Compare   \* "Stored": a status is skipped only when it is the one stored | "Remembered" (bug): when
            \* it is the one the loop itself wrote last

\* The constants take sensible values.
ASSUME Changes \in Nat /\ Check \in {"On", "Off"}
\* So do the rules for waking and for comparing statuses.
ASSUME WakeUp \in {"Every", "OnDifference", "Off"}
ASSUME Compare \in {"Stored", "Remembered"}

VARIABLES
  refused,  \* whether this node's definitions refuse the view now
  owed,     \* whether a change committed that the database has not followed with a wake yet
  seen,     \* the answer the database's last look saw
  looked,   \* the answer the loop's last look saw
  loop,     \* the loop: "due" (a round may start), "pulling" or "waiting"
  permit,   \* whether a wake is stored for the loop's next wait
  listed,   \* the status listed: "refused", "progress" or "peer" (waiting for a peer)
  memory,   \* the status the loop itself wrote last
  badPull,  \* ghost: a pull started from a look that found the view refused
  left      \* definition changes left

\* Every variable.
vars == <<refused, owed, seen, looked, loop, permit, listed, memory, badPull, left>>

\* The statuses a switch can list.
Statuses == {"refused", "progress", "peer"}

\* What each variable may hold.
TypeOK ==
  \* The three answers and the three flags are yes or no.
  /\ {refused, seen, looked, owed, permit, badPull} \subseteq BOOLEAN
  \* The loop is in one of its three states.
  /\ loop \in {"due", "pulling", "waiting"}
  \* The listing and the loop's memory hold a status.
  /\ listed \in Statuses /\ memory \in Statuses
  \* The budget only runs down.
  /\ left \in 0..Changes

\* A switch starts, refused or not, and its own transaction lists which.
Init ==
  \* Either answer may hold at the start, and everyone has seen it.
  /\ refused \in BOOLEAN /\ seen = refused /\ looked = refused
  \* No change waits for its wake.
  /\ owed = FALSE
  \* The loop is due its first round, with no wake stored.
  /\ loop = "due" /\ permit = FALSE
  \* The first status says refused, or that it waits for a peer.
  /\ listed = IF refused THEN "refused" ELSE "peer"
  /\ memory = listed
  \* Nothing went wrong yet, and every change is still to come.
  /\ badPull = FALSE /\ left = Changes

\* The loop lists `status`, unless the comparison says it is listed already.
List(status) ==
  \* The correct loop compares with the stored status, the buggy one with its memory.
  /\ listed' = IF Compare = "Remembered" /\ memory = status THEN listed ELSE status
  \* Either way it remembers what it meant to list.
  /\ memory' = status

\* A definition change commits and flips the answer.
Change ==
  \* Only while the budget lasts.
  /\ left > 0 /\ left' = left - 1
  \* Refused becomes allowed, or the other way round.
  /\ refused' = ~refused
  \* A wake follows the commit, later.
  /\ owed' = TRUE
  \* Nothing else moves in that commit.
  /\ UNCHANGED <<seen, looked, loop, permit, listed, memory, badPull>>

\* The database follows the change: it looks at the answer and wakes the loop.
Observe ==
  \* A change has not been followed yet.
  /\ owed /\ owed' = FALSE
  /\ seen' = refused
  \* The wake is stored, so a loop that is busy finds it at its next wait.
  /\ permit' = (permit \/ WakeUp = "Every" \/ (WakeUp = "OnDifference" /\ seen /= refused))
  \* Nothing else moves.
  /\ UNCHANGED <<refused, looked, loop, listed, memory, badPull, left>>

\* A round starts: the loop asks whether the view is refused.
Look ==
  \* A round is due, and it notes the answer it finds.
  /\ loop = "due" /\ looked' = refused
  /\ IF refused /\ Check = "On"
     \* Refused: it lists why and waits, with no peer asked.
     THEN /\ List("refused") /\ loop' = "waiting" /\ UNCHANGED badPull
     \* Otherwise it asks its peers; the ghost notes a pull that should not be.
     ELSE /\ loop' = "pulling" /\ badPull' = (badPull \/ refused)
          /\ UNCHANGED <<listed, memory>>
  \* The answer and the wakes are as they were.
  /\ UNCHANGED <<refused, owed, seen, permit, left>>

\* The pull admits a page and lists its progress, past the loop's own memory.
Page ==
  \* A pull runs.
  /\ loop = "pulling"
  /\ listed' = "progress"
  \* The loop itself wrote nothing.
  /\ UNCHANGED <<refused, owed, seen, looked, loop, permit, memory, badPull, left>>

\* The pull ends without completing the switch: the loop lists that it waits for
\* a peer and waits.
Fail ==
  \* A pull runs.
  /\ loop = "pulling"
  /\ List("peer") /\ loop' = "waiting"
  \* Nothing else moves.
  /\ UNCHANGED <<refused, owed, seen, looked, permit, badPull, left>>

\* A stored wake makes the waiting loop look again. Another answer than its last
\* round's starts a round at once; the same one sends it back to its wait.
Wake ==
  \* The loop waits and a wake is stored, which it uses up.
  /\ loop = "waiting" /\ permit /\ permit' = FALSE
  /\ loop' = IF refused /= looked THEN "due" ELSE "waiting"
  \* The next round decides the rest.
  /\ UNCHANGED <<refused, owed, seen, looked, listed, memory, badPull, left>>

\* The wait runs out by itself, up to ten minutes later.
Expire ==
  \* The loop waits.
  /\ loop = "waiting" /\ loop' = "due"
  \* The next round decides the rest.
  /\ UNCHANGED <<refused, owed, seen, looked, permit, listed, memory, badPull, left>>

\* Any one of the steps above.
Next == Change \/ Observe \/ Look \/ Page \/ Fail \/ Wake \/ Expire

\* Every run starts at Init and takes these steps.
Spec == Init /\ [][Next]_vars

\* No pull starts from a look that found the view refused on this node.
INV_NoRefusedPull == ~badPull

\* A loop that waits with no wake stored, once the last change has been followed
\* by its wake, lists a refusal exactly when the view is refused.
INV_ListedFollows ==
  (loop = "waiting" /\ ~permit /\ ~owed) => ((listed = "refused") = refused)

\* A waiting loop lists what its last round found, never the progress of a pull
\* that has ended.
INV_ListedAsMeant == loop = "waiting" => listed = memory
====
