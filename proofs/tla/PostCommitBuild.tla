---- MODULE PostCommitBuild ----
\* The story. A client commits a transaction that asks for a view to be
\* built. The commit lands, and then, before it answers, it starts the build
\* and waits for it, so that a client that got its answer finds the view
\* ready. The build needs transactions of its own, several in a row.
\*
\* A client may stop waiting at any moment. From then on nobody is told how
\* its commit ended, so the database lets no new transaction begin until that
\* commit is over and done with: the commit is "fenced".
\*
\* Who acts: two clients, each with one commit; each commit's follow-up, which
\* starts the build and waits; the two builds; and nobody else.
\*
\* What can go wrong: a client leaves while its build runs. The build's next
\* transaction may not begin until the commit is over, and the commit is not
\* over while its follow-up waits for the build. Neither ever moves again, and
\* nor does any other transaction of the node.
\*
\* What must never happen: work is left and nothing can move
\* (INV_NeverStuck); or a client that stayed gets its answer before its view
\* is built (INV_StayedMeansBuilt).
\*
\* How a fence is counted and how its waiters wake is PostCommitFence.tla;
\* here a fence is simply owed or not.
\*
\* Rust anchors:
\*   Leave       crates/database/db/src/txn/fence.rs Fence::abandon
\*   Land        crates/database/db/src/view/builds.rs DB::beside_commit, which starts the task
\*   Look, sleep crates/database/db/src/txn/fence.rs CommitToken::caller_left
\*   Finish      crates/database/db/src/txn/fence.rs Fence::finish
\*   Build       crates/database/db/src/view/builds.rs DB::build_views, whose transactions
\*               begin through crates/database/db/src/database/mod.rs DB::new_txn
EXTENDS Naturals

CONSTANTS
  WaitsFor,     \* what ends the follow-up's wait: "either" the build's end or its client leaving (the code)
                \* | "build" (bug): the build's end alone | "nothing" (bug): it does not wait
  LeaveWakes,   \* TRUE: a client leaving wakes the follow-up | FALSE (bug): it sleeps on
  Steps         \* how many transactions one build runs

\* The constants take sensible values.
ASSUME WaitsFor \in {"either", "build", "nothing"} /\ LeaveWakes \in BOOLEAN /\ Steps \in Nat \ {0}

\* The two commits.
C == 1..2

VARIABLES
  client,   \* each client: "waiting", "left", or "answered"
  commit,   \* each commit: "queued", "landed" while its follow-up runs, "over"
  follow,   \* each follow-up: "none", "look" (about to check), "asleep", "done"
  build,    \* each build: "none", "running", "built"
  left      \* each build's transactions still to run

\* Every variable.
vars == <<client, commit, follow, build, left>>

\* What each variable may hold.
TypeOK ==
  \* The clients and their commits are in one of their states.
  /\ client \in [C -> {"waiting", "left", "answered"}]
  /\ commit \in [C -> {"queued", "landed", "over"}]
  \* So are the follow-ups and the builds.
  /\ follow \in [C -> {"none", "look", "asleep", "done"}]
  /\ build \in [C -> {"none", "running", "built"}]
  \* A build has at most Steps transactions to run.
  /\ left \in [C -> 0..Steps]

\* Both clients wait and neither commit has begun.
Init ==
  \* The clients and their commits.
  /\ client = [c \in C |-> "waiting"] /\ commit = [c \in C |-> "queued"]
  \* No follow-up and no build yet.
  /\ follow = [c \in C |-> "none"] /\ build = [c \in C |-> "none"]
  /\ left = [c \in C |-> Steps]

\* A commit is fenced while its client has left and it is not over.
Fenced(c) == client[c] = "left" /\ commit[c] /= "over"

\* A transaction may begin only while no commit is fenced.
MayBegin == \A c \in C : ~Fenced(c)

\* A client stops waiting; the follow-up asleep on that is woken.
Leave(c) ==
  \* It was still waiting.
  /\ client[c] = "waiting"
  /\ client' = [client EXCEPT ![c] = "left"]
  /\ follow' = [follow EXCEPT ![c] = IF @ = "asleep" /\ LeaveWakes THEN "look" ELSE @]
  \* The commit goes on by itself.
  /\ UNCHANGED <<commit, build, left>>

\* The commit lands, and its follow-up starts the build as a task of its own.
Land(c) ==
  \* Once.
  /\ commit[c] = "queued"
  /\ commit' = [commit EXCEPT ![c] = "landed"]
  \* The build runs, and the follow-up is about to look.
  /\ build' = [build EXCEPT ![c] = "running"]
  /\ follow' = [follow EXCEPT ![c] = "look"]
  \* The client hears nothing yet.
  /\ UNCHANGED <<client, left>>

\* Whether the follow-up of commit c may stop waiting now.
Enough(c) ==
  \* The build's end is always enough.
  \/ build[c] = "built"
  \* So is its client having left, in the code.
  \/ WaitsFor = "either" /\ client[c] = "left"
  \* The planted bug that waits for nothing.
  \/ WaitsFor = "nothing"

\* The follow-up looks, and is done or goes to sleep.
Look(c) ==
  \* It is about to look.
  /\ follow[c] = "look"
  /\ follow' = [follow EXCEPT ![c] = IF Enough(c) THEN "done" ELSE "asleep"]
  \* Looking changes nothing else.
  /\ UNCHANGED <<client, commit, build, left>>

\* The follow-up is done, so the commit is over; a client that stayed is answered.
Finish(c) ==
  \* Its follow-up is done.
  /\ commit[c] = "landed" /\ follow[c] = "done"
  /\ commit' = [commit EXCEPT ![c] = "over"]
  /\ client' = [client EXCEPT ![c] = IF @ = "waiting" THEN "answered" ELSE @]
  \* The build goes on if it still runs.
  /\ UNCHANGED <<follow, build, left>>

\* A build runs its next transaction; the last one ends it and wakes its follow-up.
Build(c) ==
  \* It runs, and a transaction may begin.
  /\ build[c] = "running" /\ MayBegin
  /\ left' = [left EXCEPT ![c] = @ - 1]
  /\ IF left[c] = 1
     \* That was the last one.
     THEN /\ build' = [build EXCEPT ![c] = "built"]
          /\ follow' = [follow EXCEPT ![c] = IF @ = "asleep" THEN "look" ELSE @]
     \* There are more.
     ELSE UNCHANGED <<build, follow>>
  \* The clients and commits are as they were.
  /\ UNCHANGED <<client, commit>>

\* Any client, commit, follow-up or build may take its next step.
Next ==
  \* One of them moves.
  \E c \in C : Leave(c) \/ Land(c) \/ Look(c) \/ Finish(c) \/ Build(c)

\* Every run starts at Init and takes these steps.
Spec == Init /\ [][Next]_vars

\* Everything is over: both commits are done with and both views are built.
Over == \A c \in C : commit[c] = "over" /\ build[c] = "built"

\* What the node can do without a client giving up: a client that leaves must
\* never be the only way on.
Work == \E c \in C : Land(c) \/ Look(c) \/ Finish(c) \/ Build(c)

\* While anything is left to do, the node itself can take a step.
INV_NeverStuck == Over \/ ENABLED Work

\* A client that stayed until its answer finds its view built.
INV_StayedMeansBuilt == \A c \in C : client[c] = "answered" => build[c] = "built"
====
