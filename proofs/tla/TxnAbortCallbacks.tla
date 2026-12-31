---- MODULE TxnAbortCallbacks ----
\* The story. A transaction can register work to run only if it ends without
\* committing: give back a reservation, take back something it handed over.
\* We call these its abort callbacks. A transaction can end in many ways: its
\* work fails, the caller goes away half way, the engine refuses to take it
\* back, the commit loses a race, or a panic unwinds through it.
\*
\* Who acts:
\*   - the owner: the call that runs the transaction. It can be dropped at any
\*     moment, because the caller it works for can go away;
\*   - the engine (regolith): once asked to commit, it alone decides how the
\*     transaction ends, and it decides even when the owner is gone;
\*   - a detached task: finishes what a dropped owner left behind.
\*
\* What must never happen: an abort callback runs although the transaction
\* committed; or the transaction ended without committing and one of its
\* callbacks never runs, or runs twice.
\*
\* The hard moment is the commit. An owner dropped in the middle of it does not
\* know the outcome. Running the callbacks there is wrong if the commit lands,
\* and letting go of them is wrong if it does not. So they wait for the engine.
\*
\* Rust: crates/engine/storage/src/corekv/callbacks.rs TxnCallbacks (drop,
\* into_ends), Aborted (run, forget, drop);
\* crates/engine/storage/src/backends/regolith/abort_watch.rs AbortWatch (bind,
\* committed, failed, settle, drop); backends/regolith/retry.rs transact,
\* run_attempt; backends/regolith/transaction.rs RegolithTxn::commit;
\* crates/engine/datastore/src/txn.rs BasicTxn::commit, AttemptScopedTxn.
EXTENDS Naturals
\* Naturals gives us counting: 0, 1, 2 and so on, with + and -.

CONSTANTS
  Callbacks,    \* how many abort callbacks the transaction registered
  RegistryRuns, \* TRUE: a registry dropped before any commit runs them
  Undecided,    \* what an owner dropped mid-commit does: "wait", "run" or "forget"
  Cancelled,    \* what a dropped run leaves to the task: "rest", "none" or "all"
  CommitForgets \* TRUE: a commit lets go of the callbacks without running them

VARIABLES
  engine,  \* how the transaction stands: "open", "committing", "committed" or "aborted"
  holder,  \* who has the callbacks now (each value is explained at its action)
  left,    \* how many callbacks have not run yet
  ran      \* how many times any callback has run

vars == <<engine, holder, left, ran>>
\* The whole state, so an action can say "nothing else changed".

Init ==
  /\ engine = "open"        \* the transaction is still doing its work
  /\ holder = "registry"    \* the callbacks sit in the transaction's registry
  /\ left = Callbacks       \* none of them has run
  /\ ran = 0                \* so nothing has been counted

\* The transaction never reaches a commit: its work failed, its future was
\* dropped, a panic unwound through it, or the engine refused to take it back.
\* All of these drop the registry, so one step stands for them all.
NeverCommits ==
  /\ engine = "open" /\ holder = "registry"  \* no commit was asked for
  /\ engine' = "aborted"                     \* the engine rolls it back
  /\ holder' = IF RegistryRuns THEN "detached" ELSE "none"
     \* "detached": they run with nobody waiting; "none": they are gone
  /\ UNCHANGED <<left, ran>>                 \* ending runs nothing by itself

\* The owner asks the engine to commit and binds the callbacks to the outcome.
Bind ==
  /\ engine = "open" /\ holder = "registry"  \* the work succeeded
  /\ engine' = "committing"                  \* the engine has it now
  /\ holder' = "watch"                       \* the owner holds them and waits
  /\ UNCHANGED <<left, ran>>                 \* nothing runs yet

\* The engine decides, whether or not anyone is still waiting for it.
Decide ==
  /\ engine = "committing"                   \* it decides exactly once
  /\ engine' \in {"committed", "aborted"}    \* it lands, or it does not
  /\ UNCHANGED <<holder, left, ran>>         \* only the outcome is recorded

\* Where the callbacks go once somebody knows the outcome. `then` is who runs
\* them if the transaction did not commit.
AfterOutcome(then) ==
  IF engine = "aborted" THEN then            \* they must run
  ELSE IF CommitForgets THEN "none"          \* a commit lets go of them
  ELSE "detached"                            \* (the planted bug: it runs them)

\* The owner is still there when the outcome arrives, and awaits the callbacks.
OwnerLearns ==
  /\ holder = "watch"                        \* the owner is waiting
  /\ engine \in {"committed", "aborted"}     \* the outcome is in
  /\ holder' = AfterOutcome("running")       \* "running": the owner awaits them
  /\ UNCHANGED <<engine, left, ran>>         \* the outcome does not change

\* The owner is dropped while it waits for the commit.
OwnerDroppedMidCommit ==
  /\ holder = "watch"                        \* it still held the callbacks
  /\ holder' =
       IF engine # "committing"              \* the outcome is already in:
       THEN AfterOutcome("detached")         \*   act on it, with nobody waiting
       ELSE IF Undecided = "wait" THEN "waiting"  \* a task waits for the outcome
       ELSE IF Undecided = "run" THEN "detached"  \* (bug: guess it failed)
       ELSE "none"                                \* (bug: guess it landed)
  /\ UNCHANGED <<engine, left, ran>>         \* the engine never notices

\* The task left behind learns the outcome.
TaskLearns ==
  /\ holder = "waiting"                      \* the task has the callbacks
  /\ engine \in {"committed", "aborted"}     \* the outcome is in
  /\ holder' = AfterOutcome("detached")      \* it runs them or lets go
  /\ UNCHANGED <<engine, left, ran>>         \* nothing ran yet

\* One callback runs, for the owner that awaits it or detached.
RunOne ==
  /\ holder \in {"running", "detached"}      \* somebody is running them
  /\ left > 0                                \* and one is left
  /\ left' = left - 1                        \* it is taken off the queue
  /\ ran' = ran + 1                          \* and it ran
  /\ UNCHANGED <<engine, holder>>            \* the same holder goes on

\* The owner is dropped while it awaits the callbacks, some of them done.
OwnerDroppedMidRun ==
  /\ holder = "running"                      \* the owner was awaiting them
  /\ holder' = IF Cancelled = "none" THEN "none" ELSE "detached"
     \* a task takes over (the bug "none": nobody does)
  /\ left' = IF Cancelled = "all" THEN Callbacks ELSE left
     \* it goes on where the owner stopped (the bug "all": it starts over)
  /\ UNCHANGED <<engine, ran>>               \* what ran, ran

\* Nothing is left to run.
Finish ==
  /\ holder \in {"running", "detached"}      \* they were being run
  /\ left = 0                                \* and all of them did
  /\ holder' = "none"                        \* nobody holds anything now
  /\ UNCHANGED <<engine, left, ran>>         \* the end

\* Everything that can happen, and resting once it is over.
Next ==
  \/ NeverCommits \/ Bind \/ Decide          \* the transaction's own life
  \/ OwnerLearns \/ OwnerDroppedMidCommit    \* the owner meets the outcome or not
  \/ TaskLearns \/ RunOne                    \* the callbacks are carried out
  \/ OwnerDroppedMidRun \/ Finish            \* cut short, or complete
  \/ (holder = "none" /\ UNCHANGED vars)     \* the end state stays

\* Steps that cannot be put off for ever: the engine decides, whoever holds the
\* callbacks learns it, and running goes on. Being dropped is never promised.
Fairness ==
  /\ WF_vars(NeverCommits \/ Bind)           \* the work ends one way or another
  /\ WF_vars(Decide)                         \* the engine decides
  /\ WF_vars(OwnerLearns)                    \* a waiting owner hears it
  /\ WF_vars(TaskLearns)                     \* a waiting task hears it
  /\ WF_vars(RunOne)                         \* callbacks keep running
  /\ WF_vars(Finish)                         \* and the last one ends it

Spec == Init /\ [][Next]_vars /\ Fairness
\* Start in Init, take only the steps above, and keep the promises above.

\* Promise 1: no abort callback ever runs for a transaction that committed.
INV_NeverAfterCommit == engine = "committed" => ran = 0

\* Promise 2: when nobody holds the callbacks of an aborted transaction any
\* more, every one of them has run.
INV_NoneLost == (engine = "aborted" /\ holder = "none") => ran >= Callbacks

\* Promise 3: no callback runs twice.
INV_Once == ran <= Callbacks

\* Promise 4: a transaction that ends without committing gets there: all of its
\* callbacks do run, however often its owner is dropped.
LIVE_AllRun == (engine = "aborted") ~> (ran = Callbacks)

====
