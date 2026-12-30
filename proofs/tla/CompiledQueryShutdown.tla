---- MODULE CompiledQueryShutdown ----
\* The story, in plain words.
\*
\* A node keeps its compiled queries in a directory, and only one node at a
\* time may use that directory: whoever opens it holds it until they let go.
\* Compiling is slow work, so the node does not do it on a database worker. A
\* job task hands each "round" of waiting jobs to a helper thread, and the
\* round holds the directory open for as long as it runs.
\*
\* Who acts: the job task (starts rounds), the round on its helper thread (runs
\* jobs, then lets go), queries (add jobs), the shutdown, whoever owns the node
\* and drops it, and whoever opens the same directory after the shutdown.
\*
\* The job task runs in turns. At the start of a turn it looks whether it was
\* told to stop; if not, it goes on with that turn, and a stop that arrives a
\* moment later does not take the turn back.
\*
\* What can happen: the shutdown arrives while a round is in the middle of a
\* job. Stopping the job task does not stop the round: the helper thread keeps
\* running and keeps holding the directory.
\*
\* What must never happen: the shutdown waited to the end, reports "closed",
\* and the next open of the same directory finds it still held. And the
\* shutdown must not wait for a line of jobs that had not started when it told
\* the job task to stop.
\*
\* A node stops its background tasks one after the other. Until its shutdown
\* reaches the job task the round works as before. That stretch is not in this
\* story: here the node counts as running until the job task is told to stop.
\*
\* The guards:
\*   1. A round carries a pass. There is one pass, so the shutdown can wait for
\*      it: it has the pass only when no round has it. The task takes the pass
\*      before it queues the round for a helper thread, because a queued round
\*      already holds the directory.
\*   2. The round lets go of the directory first and gives the pass back last.
\*   3. The shutdown waits for the job task to end before it asks for the pass,
\*      so a turn that began before the stop cannot start a round behind its
\*      back.
\*   4. The round looks at a stop flag before each job and takes none once the
\*      flag is up. Looking and starting are two steps, so one job the round
\*      took just before the flag went up may still start after it: the wait is
\*      for at most one job, never for the line.
\*   5. The node itself holds the directory too, and keeps holding it after
\*      its shutdown, so its counters can still be read. It lets go when it is
\*      dropped. So whoever opens the directory again drops the old node
\*      first: a shutdown alone does not free it.
\*
\* The node waits a bounded time for all this (GiveUp below). If one job, or
\* the round's wait for a free helper thread, lasts longer than that, the
\* shutdown goes on without the pass and the next open may find the directory
\* held. The promise is therefore about a shutdown that did not run out of
\* time; MC_CompiledQueryShutdown_Red_WaitRunsOut.cfg shows the other case.
\*
\* crates/database/db/src/compiled_queries/job_task.rs: Rounds is the pass and
\* the stop flag, JobTask is what the shutdown stops and waits for.
\* crates/database/db/src/compiled_queries/mod.rs run_round starts a round.
\* crates/database/db/src/compiled_queries/sharing.rs
\* PeerInbox::round_until_stopped is the round.
\* crates/entry-points/defra-node/src/background_tasks.rs
\* BackgroundTasks::shutdown is the shutdown's bounded wait.
\* crates/entry-points/defra-node/src/lib.rs NodeState::compiled_queries is the
\* node's own hold: Node::shutdown keeps it, dropping the Node lets go.

\* Numbers, for counting jobs.
EXTENDS Naturals

\* MaxJobs: how many jobs may wait at once.
\* AwaitTask: TRUE keeps guard 3, FALSE removes it.
\* WaitForRound: TRUE keeps guard 1, FALSE removes it.
\* ReleaseLast: TRUE keeps guard 2, FALSE gives the pass back first.
\* StopBetweenJobs: TRUE keeps guard 4, FALSE removes it.
\* PromiseNamesTheBound: TRUE reads the promise as the node makes it, with the
\*   bounded wait as its one exception. FALSE reads it without the exception.
\* DropBeforeReopen: TRUE keeps guard 5, FALSE reopens after the shutdown
\*   alone.
CONSTANTS MaxJobs, AwaitTask, WaitForRound, ReleaseLast, StopBetweenJobs, PromiseNamesTheBound, DropBeforeReopen

\* task: the job task: "idle" between turns, "inTurn" during a turn that
\*   began before any stop, or "stopped".
\* round: the round, queued for or on the helper thread: "none", "running" or
\*   "ended".
\* roundHolds: TRUE while the round holds the directory open.
\* pass: who has the pass, "free" or "round".
\* stopFlag: TRUE once the shutdown told the job task to stop.
\* jobs: how many jobs wait.
\* taken: TRUE while the round has taken a job and not started it yet.
\* startedAfterStop: jobs a round started after the stop flag went up.
\* node: "running", "stopping", "closed", then "reopened".
\* gaveUp: TRUE if the shutdown ran out of time and went on without the pass.
\* heldAtReopen: TRUE if the reopen found the directory still held.
\* nodeHolds: TRUE while the node itself holds the directory open: from its
\*   start until it is dropped.
VARIABLES task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds

\* All variables together, for "nothing else changes".
vars == <<task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* At the start the node runs, the task is between turns, no round runs,
\* nobody holds anything, no job waits.
Init == /\ task = "idle"
        /\ round = "none"
        /\ roundHolds = FALSE
        /\ pass = "free"
        /\ stopFlag = FALSE
        /\ jobs = 0
        /\ taken = FALSE
        /\ startedAfterStop = 0
        /\ node = "running"
        /\ gaveUp = FALSE
        /\ heldAtReopen = FALSE
        /\ nodeHolds = TRUE

\* A query adds a job. In this story queries stop arriving once the job task
\* was told to stop; a job that arrives later would only wait unstarted.
NewJob == /\ node = "running"
          /\ jobs < MaxJobs
          /\ jobs' = jobs + 1
          /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The job task begins a turn. It looks whether it was told to stop, and
\* begins the turn only if it was not.
BeginTurn == /\ task = "idle"
             /\ ~stopFlag
             /\ task' = "inTurn"
             /\ UNCHANGED <<round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The task, in a turn, starts a round: it takes the pass and queues the round
\* for a helper thread. From that moment the round holds the directory, also
\* while it still waits for a free thread. The turn is over: the task now
\* waits for its round, so there is only one round at a time. Nothing here
\* looks at the stop flag: the turn began before the stop.
StartRound == /\ task = "inTurn"
              /\ round = "none"
              /\ pass = "free"
              /\ pass' = "round"
              /\ round' = "running"
              /\ roundHolds' = TRUE
              /\ task' = "idle"
              /\ UNCHANGED <<stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The task's turn ends without a new round.
EndTurn == /\ task = "inTurn"
           /\ task' = "idle"
           /\ UNCHANGED <<round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The round looks at the stop flag and takes the next job. With guard 4 it
\* takes none once the flag is up.
TakeJob == /\ round = "running"
           /\ ~taken
           /\ jobs > 0
           /\ (StopBetweenJobs => ~stopFlag)
           /\ jobs' = jobs - 1
           /\ taken' = TRUE
           /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The round starts the job it took, and runs it to its end. This is a step of
\* its own: the flag may have gone up since the round looked. A job started
\* after the flag went up is counted.
StartJob == /\ round = "running"
            /\ taken
            /\ taken' = FALSE
            /\ startedAfterStop' = IF stopFlag THEN startedAfterStop + 1 ELSE startedAfterStop
            /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, jobs, node, gaveUp, heldAtReopen, nodeHolds>>

\* The round has nothing more to take: no job waits, or the flag is up.
RoundEnds == /\ round = "running"
             /\ ~taken
             /\ (jobs = 0 \/ (StopBetweenJobs /\ stopFlag))
             /\ round' = "ended"
             /\ UNCHANGED <<task, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The ended round lets go of the directory. Without guard 2 it does this only
\* after it gave the pass back.
DropHold == /\ round = "ended"
            /\ roundHolds
            /\ (~ReleaseLast => pass # "round")
            /\ roundHolds' = FALSE
            /\ UNCHANGED <<task, round, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The ended round gives the pass back. With guard 2 it does this only after
\* it let go of the directory.
GiveBack == /\ round = "ended"
            /\ pass = "round"
            /\ (ReleaseLast => ~roundHolds)
            /\ pass' = "free"
            /\ UNCHANGED <<task, round, roundHolds, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The round holds nothing any more and is gone; the task may start another.
RoundGone == /\ round = "ended"
             /\ ~roundHolds
             /\ pass # "round"
             /\ round' = "none"
             /\ UNCHANGED <<task, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The shutdown reaches the job task: the stop flag goes up and the task is
\* told to stop.
Stop == /\ node = "running"
        /\ node' = "stopping"
        /\ stopFlag' = TRUE
        /\ UNCHANGED <<task, round, roundHolds, pass, jobs, taken, startedAfterStop, gaveUp, heldAtReopen, nodeHolds>>

\* The task, told to stop and between turns, ends instead of beginning its
\* next turn. A round it started keeps running without it.
TaskEnds == /\ stopFlag
            /\ task = "idle"
            /\ task' = "stopped"
            /\ UNCHANGED <<round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen, nodeHolds>>

\* The shutdown finishes. With guard 3 it first waits for the task to end.
\* With guard 1 it then takes the pass, which it gets only when no round has
\* it, and gives it straight back.
Close == /\ node = "stopping"
         /\ (AwaitTask => task = "stopped")
         /\ (WaitForRound => pass = "free")
         /\ node' = "closed"
         /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, gaveUp, heldAtReopen, nodeHolds>>

\* The shutdown runs out of time. The model has no clock, so this may happen
\* at any moment of the wait: the shutdown goes on without the task having
\* ended and without the pass, and writes down that it gave up.
GiveUp == /\ node = "stopping"
          /\ node' = "closed"
          /\ gaveUp' = TRUE
          /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, heldAtReopen, nodeHolds>>

\* Whoever owns the node drops it after its shutdown returned. Only now does
\* the node itself let go of the directory.
DropNode == /\ node = "closed"
            /\ nodeHolds
            /\ nodeHolds' = FALSE
            /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, node, gaveUp, heldAtReopen>>

\* Someone opens the same directory after the shutdown. With guard 5 only
\* after the old node was dropped. What they find is written down: held, by a
\* round or by the old node, or free.
Reopen == /\ node = "closed"
          /\ (DropBeforeReopen => ~nodeHolds)
          /\ node' = "reopened"
          /\ heldAtReopen' = (roundHolds \/ nodeHolds)
          /\ UNCHANGED <<task, round, roundHolds, pass, stopFlag, jobs, taken, startedAfterStop, gaveUp, nodeHolds>>

\* Every step is one of the actions above.
Next == \/ NewJob
        \/ BeginTurn
        \/ StartRound
        \/ EndTurn
        \/ TakeJob
        \/ StartJob
        \/ RoundEnds
        \/ DropHold
        \/ GiveBack
        \/ RoundGone
        \/ Stop
        \/ TaskEnds
        \/ Close
        \/ GiveUp
        \/ DropNode
        \/ Reopen

\* The system: it starts at Init and every step is a Next step or changes nothing.
Spec == Init /\ [][Next]_vars

\* The same system, with the promise that whoever can take a step keeps
\* getting the chance: a turn ends, the task ends, the round finishes and lets
\* go, the shutdown finishes. Nothing here promises that queries or new rounds
\* happen, and nothing promises that the shutdown runs out of time: GiveUp gets
\* no such promise, so the shutdown has to be able to finish by waiting.
SpecLive == /\ Spec
            /\ WF_vars(EndTurn)
            /\ WF_vars(TakeJob)
            /\ WF_vars(StartJob)
            /\ WF_vars(RoundEnds)
            /\ WF_vars(DropHold)
            /\ WF_vars(GiveBack)
            /\ WF_vars(RoundGone)
            /\ WF_vars(TaskEnds)
            /\ WF_vars(Close)

\* Promise: whoever opens the directory after a shutdown that waited to the
\* end, and after the old node was dropped, finds it free. Only a shutdown that
\* ran out of time can leave it held.
\* Read without that exception (PromiseNamesTheBound = FALSE) the promise is
\* "free at every reopen", which is more than the node delivers.
INV_DirectoryFreeAtReopen == heldAtReopen => (PromiseNamesTheBound /\ gaveUp)

\* Promise: once the job task was told to stop a round starts at most one
\* more job, the one it had already taken, so the shutdown never waits for the
\* line of jobs.
INV_AtMostOneJobStartsAfterStop == startedAfterStop <= 1

\* Promise: a shutdown that began also finishes, by waiting alone.
PROP_ShutdownEnds == (node = "stopping") ~> (node = "closed")
====
