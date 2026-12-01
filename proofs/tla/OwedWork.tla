---- MODULE OwedWork ----
\* The story: a write can owe work that is done later, after it commits. A
\* deferred index owes moving a counter's index entry; other kinds owe other
\* work. Each place work is owed is a target. The write leaves a note in the
\* target's log in its own transaction, so the note lands or vanishes with the
\* write. What one page of work does to a log is in DeferredIndex.tla and
\* OwedPage.tla. This model is about who asks for the work and when the one
\* drain task gets to it.
\*
\* A write that owes a target also asks for a drain of it. The drain task
\* sleeps until it is asked, until its sweep timer is due, or until a failing
\* target's retry timer is due. When it wakes it runs a pass: the targets it
\* was asked for, every target on a sweep, or the one target whose retry is
\* due. In a pass each target gets one turn. A turn may leave more work, may
\* succeed, or may fail. The sweep also covers what a crash forgot: a reopened
\* node runs one sweep pass first (the settle at open).
\*
\* A failed target waits: plain requests leave it alone, so it does not fail
\* again on every write. Its retry timer, armed when it fails and never pushed
\* back, or the sweep, whichever comes first, tries it again. How long the
\* retry waits (doubling, capped, jittered) is in OwedBackoff.lean; here the
\* timer is simply due at some point.
\*
\* Who acts: a hot target written all the time; a quiet target written by a
\* purge and by a batch update, whose turn can fail once; a poison target
\* whose turn always fails; the drain task; time; one crash; someone reading
\* the status.
\*
\* A batch update owes the quiet target once per item but asks for its drain
\* once per attempt: the first item it owes registers the one commit callback,
\* the rest see it already asked. The batch may abort and run again, and the
\* note that it already asked must not outlive the attempt, or the next
\* attempt commits work nobody asked for.
\*
\* The status says which targets wait: those asked for, those a running pass
\* took and has not visited yet, and those failing. It is read live, so it
\* must count every target with work that someone asked for.
\*
\* What must never happen: a target owes work that nobody has asked for and no
\* pass is about to do; a failed target is tried again by a plain request; the
\* status leaves out a target that owes asked-for work; the quiet target stays
\* owed forever while the hot target keeps the task busy.
\*
\* A turn that does some items but leaves one owed because it fails is kept
\* for the retry and the sweep without a wake, as a failed target is here.
\* Requests still do the target's other items and skip that one; each retry
\* and sweep tries it again.
\*
\* The task also keeps, per target, how many entries its next page takes: it
\* grows while pages come back full and shrinks once the backlog is gone or a
\* turn fails. That changes how much one turn does, not who asks for it, so
\* here a turn is still one unit of work, and a turn that leaves work asks
\* again as before.
\*
\* Work that waits on the network, such as embedding chunks, runs in a lane of
\* its own: a second drain with its own requests, timers and status, in the
\* same background task. The lanes share nothing, so each is this model, and a
\* slow remote never delays the other lane's targets.
\*
\* Code it models:
\*   crates/database/db/src/owed/pass.rs      pass (turns per scope, failures kept,
\*                                            failing targets left to their retry,
\*                                            the board published per turn)
\*   crates/database/db/src/owed/task.rs      Drain::next_wake (a due sweep first,
\*                                            then a due retry), Drain::serve,
\*                                            Drain::settle (the sweep at open), Drain::start
\*   crates/database/db/src/owed/start.rs     DB::start_owed_work, DB::run_owed_work, Lane::run
\*                                            (the fixed sweep deadline)
\*   crates/database/db/src/owed/health.rs    Health::backing_off, Health::arm (a pending
\*                                            retry is never pushed back), Health::fired
\*   crates/database/db/src/owed/requests.rs  Requests::request, defer, take (a set: queue below)
\*   crates/database/db/src/owed/status.rs    status (requests, draining and failing targets)
\*   crates/database/db/src/owed/note.rs      owe and Asks (the first owe of a target asks
\*                                            on commit; the note is built per attempt)
\*   crates/database/db/src/index/manager/deferred.rs  IndexManager::owe (a deferred index owes)
\*   crates/database/db/src/write/autocommit/create.rs, delete.rs  the batch: one manager
\*                                            per attempt, many items
\*   crates/database/db/src/collection/ops/purge.rs    purge_documents (asks like any write)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Poison,        \* the target whose turn always fails; first in the task's order
  Hot,           \* the target a steady stream of writes keeps owing
  Quiet,         \* the target a purge and a batch update owe; its turn may fail once
  Interval,      \* how many ticks pass before the sweep is due
  Isolate,       \* "On": a failing target leaves the rest of the pass alone | "Off": the pass stops there
  KeepFailed,    \* "On": a failed target is kept for later | "Off": its request is dropped
  Requeue,       \* "On": a target with work left after its turn asks again | "Off": it does not
  PurgeRequests, \* "On": a purge asks for a drain like any write | "Off": it only owes
  SweepTimer,    \* "Fixed": a request does not push the sweep back | "Rearm": every pass restarts it | "None": no sweep
  SweepFirst,    \* "On": a due sweep wins over a stored request | "Off": either may win
  AskOnce,       \* "PerTxn": a batch asks once per attempt | "PerDoc": once per item | "Shared": its note outlives the attempt
  Retry,         \* "On": a failed target arms a retry timer | "Off": only the sweep tries it again
  FailedWaits,   \* "On": a plain request leaves a failed target alone | "Off": it tries it again
  RetryFirst,    \* "On": a due retry wins over a stored request | "Off": either may win
  StatusPass     \* "On": the status counts the targets a running pass took | "Off": it forgets them

\* The three targets, in the order a pass visits them.
Targets == {Poison, Hot, Quiet}

\* The poison target comes first, so a pass that stops at it skips the others.
ASSUME Poison < Hot /\ Hot < Quiet
\* The sweep needs at least two ticks, so a pass can come between them.
ASSUME Interval \in Nat /\ Interval >= 2
\* Each switch takes one of its values.
ASSUME Isolate \in {"On", "Off"}
ASSUME KeepFailed \in {"On", "Off"}
ASSUME Requeue \in {"On", "Off"}
ASSUME PurgeRequests \in {"On", "Off"}
ASSUME SweepTimer \in {"Fixed", "Rearm", "None"}
ASSUME SweepFirst \in {"On", "Off"}
ASSUME AskOnce \in {"PerTxn", "PerDoc", "Shared"}
ASSUME Retry \in {"On", "Off"}
ASSUME FailedWaits \in {"On", "Off"}
ASSUME RetryFirst \in {"On", "Off"}
ASSUME StatusPass \in {"On", "Off"}

VARIABLES
  owed,      \* turns of work each target's log holds: 0, 1, or 2 (2 means "more than one turn")
  queue,     \* the targets asked for that no pass has taken yet
  permit,    \* whether a wake is stored for the task (it holds at most one)
  failed,    \* the targets whose last turn failed
  armed,     \* the targets with a retry timer running
  ripe,      \* the targets whose retry timer ran out and wait for the task
  spent,     \* the targets retried since the last request or sweep pass
  timer,     \* ticks since the sweep was armed
  pc,        \* the task: "Wait" (asleep) or "Pass" (running a pass)
  todo,      \* the targets the running pass has still to visit
  taken,     \* the requests the running pass took and has not visited yet
  scope,     \* the running pass: "Sweep", "Request" or "Retry"
  early,     \* whether a plain request ever ran a turn of a failed target
  flaky,     \* whether the quiet target's one failure can still happen
  purged,    \* whether the purge happened
  tx,        \* the batch update's attempt: "Idle" (none open) or "Open"
  tries,     \* how many attempts the batch has started, at most two
  docs,      \* items the open attempt owes the quiet target, at most two
  asks,      \* commit callbacks the open attempt registered for the quiet target
  noted,     \* whether the batch's note says the quiet target is already asked for
  crashed    \* whether the one crash happened

\* Every variable, for stuttering and fairness.
vars == <<owed, queue, permit, failed, armed, ripe, spent, timer, pc, todo, taken, scope, early,
          flaky, purged, tx, tries, docs, asks, noted, crashed>>

\* The batch's variables, for the steps that leave them alone.
batch == <<tx, tries, docs, asks, noted>>

\* The task's pass variables, for the steps that leave them alone.
task == <<pc, todo, taken, scope, early>>

\* The retry timers, for the steps that leave them alone.
retries == <<armed, ripe, spent>>

\* The first target of a set in the task's order.
First(S) == CHOOSE i \in S : \A j \in S : i <= j

\* The sweep is due: the timer ran out, if there is a sweep at all.
Due == SweepTimer /= "None" /\ timer = Interval

\* One more turn of work for target i, capped at 2.
Owe(i) == owed' = [owed EXCEPT ![i] = IF @ < 2 THEN @ + 1 ELSE @]

\* What the status reports as waiting: requests, failing targets, and the
\* requests the running pass took, unless the bug forgets those.
Reported == queue \cup failed \cup (IF StatusPass = "On" THEN taken ELSE {})

\* Every variable stays in its range.
TypeOK ==
  /\ owed \in [Targets -> 0..2]          \* turns owed
  /\ queue \subseteq Targets             \* requests
  /\ permit \in BOOLEAN                  \* the stored wake
  /\ failed \subseteq Targets            \* failures
  /\ armed \subseteq Targets             \* retry timers
  /\ ripe \subseteq Targets              \* retry timers that ran out
  /\ spent \subseteq Targets             \* targets retried since the last request or sweep
  /\ timer \in 0..Interval               \* the sweep timer
  /\ pc \in {"Wait", "Pass"}             \* the task's step
  /\ todo \subseteq Targets              \* the pass's work
  /\ taken \subseteq Targets             \* the pass's taken requests
  /\ scope \in {"Sweep", "Request", "Retry"}   \* the pass's kind
  /\ early \in BOOLEAN                   \* a failed target tried by a request
  /\ tx \in {"Idle", "Open"}             \* the batch's attempt
  /\ tries \in 0..2                      \* attempts started
  /\ docs \in 0..2                       \* items owed by the attempt
  /\ asks \in 0..2                       \* callbacks the attempt registered
  /\ noted \in BOOLEAN                   \* the batch's note

\* The node opens with the poison target owing work, and settles: a sweep pass first.
Init ==
  /\ owed = [i \in Targets |-> IF i = Poison THEN 1 ELSE 0]   \* only the poison target owes
  /\ queue = {}                          \* nobody asked yet
  /\ permit = FALSE                      \* no wake stored
  /\ failed = {}                         \* nothing failed yet
  /\ armed = {}                          \* no retry timer yet
  /\ ripe = {}                           \* and none ran out
  /\ spent = {}                          \* and nothing was retried
  /\ timer = 0                           \* the sweep was just armed
  /\ pc = "Pass"                         \* the settle at open runs first
  /\ todo = Targets                      \* it visits every target
  /\ taken = {}                          \* it took no requests: there were none
  /\ scope = "Sweep"                     \* the settle is a sweep
  /\ early = FALSE                       \* no request has tried a failed target
  /\ flaky = TRUE                        \* the quiet target can still fail once
  /\ purged = FALSE                      \* no purge yet
  /\ tx = "Idle" /\ tries = 0            \* no batch attempt yet
  /\ docs = 0 /\ asks = 0                \* nothing owed or asked by one
  /\ noted = FALSE                       \* and no note
  /\ crashed = FALSE                     \* no crash yet

\* A write to the hot target commits: it owes a turn and asks for a drain.
HotWrite ==
  /\ Owe(Hot)                            \* the log grows
  /\ queue' = queue \cup {Hot}           \* the commit asks for the target
  /\ permit' = TRUE                      \* and wakes the task
  /\ UNCHANGED <<failed, retries, timer, task, flaky, purged, batch, crashed>>

\* A purge on the quiet collection commits: it owes, and asks only if purges ask.
Purge ==
  /\ ~purged                             \* one purge is enough to explore
  /\ purged' = TRUE
  /\ Owe(Quiet)                          \* the log grows
  /\ IF PurgeRequests = "On"
     THEN queue' = queue \cup {Quiet} /\ permit' = TRUE   \* asks like any write
     ELSE UNCHANGED <<queue, permit>>                     \* owes in silence
  /\ UNCHANGED <<failed, retries, timer, task, flaky, batch, crashed>>

\* A batch update on the quiet collection starts an attempt: a fresh manager,
\* so a fresh note, unless the bug keeps the note across attempts.
BatchBegin ==
  /\ tx = "Idle" /\ tries < 2           \* an abort and one more try are enough to explore
  /\ tx' = "Open" /\ tries' = tries + 1 \* the attempt opens
  /\ docs' = 0 /\ asks' = 0              \* nothing owed or asked yet
  /\ noted' = IF AskOnce = "Shared" THEN noted ELSE FALSE   \* the bug: the note survives
  /\ UNCHANGED <<owed, queue, permit, failed, retries, timer, task, flaky, purged, crashed>>

\* The attempt owes the quiet target one item. Only the first owe of the
\* attempt registers the commit callback, unless the bug asks per item.
BatchOwe ==
  /\ tx = "Open" /\ docs < 2             \* two items are enough to explore
  /\ docs' = docs + 1                    \* one more item owed, in the attempt only
  /\ IF AskOnce = "PerDoc" \/ ~noted
     THEN asks' = asks + 1 /\ noted' = TRUE   \* registers a callback and notes it
     ELSE UNCHANGED <<asks, noted>>           \* already asked in this attempt
  /\ UNCHANGED <<owed, queue, permit, failed, retries, timer, task, flaky, purged, tx, tries, crashed>>

\* The attempt commits: its items land in the log and its callback asks
\* for the drain. A second ask would add nothing to the set.
BatchCommit ==
  /\ tx = "Open" /\ docs > 0             \* it owes something
  /\ Owe(Quiet)                          \* the log grows
  /\ IF asks > 0
     THEN queue' = queue \cup {Quiet} /\ permit' = TRUE   \* the callback asks and wakes the task
     ELSE UNCHANGED <<queue, permit>>                     \* nobody asks
  /\ tx' = "Idle" /\ docs' = 0 /\ asks' = 0   \* the attempt is over
  /\ UNCHANGED <<failed, retries, timer, task, flaky, purged, tries, noted, crashed>>

\* The attempt aborts: its items and callbacks are dropped unrun.
BatchAbort ==
  /\ tx = "Open"                         \* an attempt is open
  /\ tx' = "Idle" /\ docs' = 0 /\ asks' = 0   \* nothing it did stays
  /\ UNCHANGED <<owed, queue, permit, failed, retries, timer, task, flaky, purged, tries, noted, crashed>>

\* Time passes toward the sweep.
Tick ==
  /\ SweepTimer /= "None"                \* there is a timer to run
  /\ timer < Interval                    \* it has not run out
  /\ timer' = timer + 1
  /\ UNCHANGED <<owed, queue, permit, failed, retries, task, flaky, purged, batch, crashed>>

\* The task wakes for the sweep: every target, and the requests too.
WakeSweep ==
  /\ pc = "Wait"                         \* asleep
  /\ Due                                 \* the sweep is due
  /\ pc' = "Pass" /\ scope' = "Sweep"    \* a sweep pass starts
  /\ todo' = Targets                     \* it visits every target
  /\ taken' = queue                      \* it takes the requests with it
  /\ queue' = {}                         \* so they leave the request set
  /\ timer' = 0                          \* the sweep is armed again
  /\ spent' = {}                         \* every target gets a retry again
  /\ UNCHANGED <<owed, permit, failed, armed, ripe, early, flaky, purged, batch, crashed>>

\* Target i's retry timer runs out, whatever the task is doing. Each retry
\* of a target waits twice as long as the one before, so the model lets a
\* target's timer run out only once between two request or sweep passes: a
\* failing target cannot hold the requests off with back to back retries.
Ripen(i) ==
  /\ i \in armed                         \* its timer is running
  /\ i \notin spent                      \* and it was not just retried
  /\ armed' = armed \ {i}                \* the timer stops
  /\ ripe' = ripe \cup {i}               \* waiting for the task to notice
  /\ UNCHANGED <<owed, queue, permit, failed, spent, timer, task, flaky, purged, batch, crashed>>

\* The task wakes for target i's due retry and retries that one target.
WakeRetry(i) ==
  /\ pc = "Wait"                         \* asleep
  /\ i \in ripe                          \* its retry is due
  /\ SweepFirst = "On" => ~Due           \* a due sweep goes first when the guard is on
  /\ ripe' = ripe \ {i}                  \* the timer is spent
  /\ spent' = spent \cup {i}             \* and the target was just retried
  /\ pc' = "Pass" /\ scope' = "Retry"    \* a retry pass starts
  /\ todo' = {i}                         \* it visits that target only
  /\ taken' = queue \cap {i}             \* it takes that target's request, if there is one
  /\ queue' = queue \ {i}                \* so a commit after this asks afresh
  /\ UNCHANGED <<owed, permit, failed, armed, timer, early, flaky, purged, batch, crashed>>

\* The task wakes for a request and takes every target asked for.
WakeRequest ==
  /\ pc = "Wait"                         \* asleep
  /\ permit                              \* a wake is stored
  /\ SweepFirst = "On" => ~Due           \* a due sweep goes first when the guard is on
  /\ RetryFirst = "On" => ripe = {}      \* and so do due retries
  /\ pc' = "Pass" /\ scope' = "Request"  \* a request pass starts
  /\ todo' = queue                       \* it visits what was asked for
  /\ taken' = queue                      \* the status keeps counting those
  /\ queue' = {} /\ permit' = FALSE      \* the requests and the wake are taken
  /\ timer' = IF SweepTimer = "Rearm" THEN 0 ELSE timer   \* the bug: a pass pushes the sweep back
  /\ spent' = {}                         \* every target gets a retry again
  /\ UNCHANGED <<owed, failed, armed, ripe, early, flaky, purged, batch, crashed>>

\* A turn of target i runs in this pass: always on a sweep or a retry, and on
\* a request only if i is not failing, unless the bug lets it.
Runs(i) == scope /= "Request" \/ i \notin failed \/ FailedWaits = "Off"

\* The retry timers after target i fails: one more if retries are on, unless
\* one is already running or due for it, which is never pushed back.
ArmFor(i) == IF Retry = "On" /\ i \notin ripe THEN armed \cup {i} ELSE armed

\* The pass visits its next target.
Visit ==
  /\ pc = "Pass" /\ todo /= {}           \* a pass with work left
  /\ LET i == First(todo) IN             \* the next target in order
     /\ taken' = taken \ {i}             \* whatever happens, it is visited now
     /\ early' = (early \/ (Runs(i) /\ scope = "Request" /\ i \in failed))   \* the bug's mark
     /\ \/ /\ ~Runs(i)                   \* a failed target waits for its retry or the sweep
           /\ queue' = queue \cup {i}    \* it is kept, without a wake
           /\ todo' = todo \ {i}         \* the pass moves on
           /\ UNCHANGED <<owed, permit, failed, armed, flaky>>
        \/ /\ Runs(i)                    \* its turn runs
           /\ owed[i] = 0                \* and finds nothing owed
           /\ failed' = failed \ {i}     \* that counts as a success
           /\ todo' = todo \ {i}         \* the pass moves on
           /\ UNCHANGED <<owed, queue, permit, armed, flaky>>
        \/ /\ Runs(i)                    \* its turn runs
           /\ owed[i] > 0                \* with work to do
           /\ i = Poison \/ (i = Quiet /\ flaky)   \* and fails
           /\ flaky' = IF i = Quiet THEN FALSE ELSE flaky   \* the quiet target fails once only
           /\ failed' = failed \cup {i}  \* the failure is remembered
           /\ armed' = ArmFor(i)         \* and its retry timer runs (a running one stays as it is)
           /\ queue' = IF KeepFailed = "On" THEN queue \cup {i} ELSE queue   \* kept for later, without a wake
           /\ todo' = IF Isolate = "On" THEN todo \ {i} ELSE {}   \* the bug: the rest of the pass is dropped
           /\ UNCHANGED <<owed, permit>>
        \/ /\ Runs(i)                    \* its turn runs
           /\ owed[i] > 0 /\ i /= Poison \* with work it can do
           /\ ~(i = Quiet /\ flaky)      \* and does not fail
           /\ owed' = [owed EXCEPT ![i] = @ - 1]   \* one turn of work is done
           /\ failed' = failed \ {i}     \* it drains again
           /\ IF owed[i] > 1 /\ Requeue = "On"
              THEN queue' = queue \cup {i} /\ permit' = TRUE   \* more left: it asks again, after the others
              ELSE UNCHANGED <<queue, permit>>
           /\ todo' = todo \ {i}         \* the pass moves on
           /\ UNCHANGED <<armed, flaky>>
  /\ UNCHANGED <<ripe, spent, timer, pc, scope, purged, batch, crashed>>

\* The pass is over and the task goes back to sleep.
PassEnd ==
  /\ pc = "Pass" /\ todo = {}            \* nothing left to visit
  /\ pc' = "Wait"                        \* asleep again
  /\ taken' = {}                         \* a pass that stopped early took nothing more
  /\ UNCHANGED <<owed, queue, permit, failed, retries, timer, todo, scope, early, flaky, purged, batch, crashed>>

\* A crash forgets the requests, the wake, the failures, the timers and an
\* open attempt; the logs stay. The reopened node settles with a sweep pass.
Crash ==
  /\ ~crashed                            \* one crash is enough to explore
  /\ crashed' = TRUE
  /\ queue' = {} /\ permit' = FALSE      \* requests lived in memory only
  /\ failed' = {} /\ armed' = {}         \* so did the failures and their timers
  /\ ripe' = {} /\ spent' = {}           \* due or not
  /\ pc' = "Pass" /\ todo' = Targets /\ scope' = "Sweep"   \* the settle at open
  /\ taken' = {}                         \* it took no requests
  /\ timer' = 0                          \* a fresh sweep timer
  /\ tx' = "Idle" /\ docs' = 0 /\ asks' = 0   \* an open attempt dies with the process
  /\ noted' = FALSE                      \* and so does the note
  /\ UNCHANGED <<owed, early, flaky, purged, tries>>

\* Any one step happens next.
Next ==
  \/ HotWrite \/ Purge \/ Tick
  \/ BatchBegin \/ BatchOwe \/ BatchCommit \/ BatchAbort
  \/ WakeSweep \/ WakeRequest \/ Visit \/ PassEnd \/ Crash
  \/ \E i \in Targets : Ripen(i) \/ WakeRetry(i)

\* A due retry is served whenever the task waits often enough: the task
\* polls every due timer before the requests, so one due timer cannot hide
\* another. Without that order only plain weak fairness is left.
RetryServed(i) == IF RetryFirst = "On" THEN SF_vars(WakeRetry(i)) ELSE WF_vars(WakeRetry(i))

\* Time passes, the task keeps running when it can, timers run out, due
\* retries are served as above, and the hot target is written forever.
Fairness ==
  /\ WF_vars(Tick) /\ WF_vars(WakeSweep) /\ WF_vars(WakeRequest)
  /\ WF_vars(Visit) /\ WF_vars(PassEnd) /\ WF_vars(HotWrite)
  /\ \A i \in Targets : WF_vars(Ripen(i)) /\ RetryServed(i)

\* Start in Init, take any steps, under the fairness above.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every value stays in its range.
INV_TypeOK == TypeOK

\* Work a target owes is always asked for, or in the pass now running.
INV_OwedKept == \A i \in Targets : owed[i] > 0 => i \in queue \cup todo

\* An attempt registers at most one commit callback per target it owes.
INV_OneAsk == asks <= 1

\* A failed target is tried again only by its retry or a sweep, never by a plain request.
INV_FailedWaits == ~early

\* The status counts every target that owes work someone asked for.
INV_StatusCovers == \A i \in Targets : (owed[i] > 0 /\ i \in queue \cup taken) => i \in Reported

\* The quiet target ends up owing nothing, however busy the hot target keeps the task.
PROP_QuietSettles == <>[](owed[Quiet] = 0)
====
