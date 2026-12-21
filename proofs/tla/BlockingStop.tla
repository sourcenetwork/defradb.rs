---- MODULE BlockingStop ----
\* The story, in plain words.
\*
\* A pool keeps a few helper threads for work that has to block. A caller hands
\* them a job through a small queue. When the queue is full the caller waits for
\* room. The pool's stop tells the helper threads to finish the queued jobs and
\* stop, and then waits until every thread says "I have stopped". Whoever stops
\* the pool relies on that word: once all have given it, no job is left
\* anywhere, so nothing a job holds (a file, a lock) outlives the stop.
\*
\* Who acts: the callers (each hands in one job, or gives up), the helper
\* threads, and whoever closes the pool.
\*
\* What can happen: a caller looked, saw the pool open, and is on its way to
\* put its job in the queue when the pool closes and the threads find the
\* queue empty. If they all said "stopped" now, the caller's job would land in
\* the queue afterwards, with nobody to run it. So the callers that are on
\* their way ("in their window") are counted, and the last thread to leave
\* waits for them. A caller that waits for room may give up: its task was
\* stopped, or its timeout passed. And several threads may leave at the same
\* moment.
\*
\* What must never happen: every thread said "stopped" and a job is still in
\* the queue, or still in the hands of a caller that gave up. And no thread
\* may wait for ever: a pool that closed also stops.
\*
\* The guards:
\*   1. The last thread says "stopped" only when the queue is empty and no
\*      caller is in its window.
\*   2. A caller that gives up waiting for room leaves its window, like one
\*      that finished.
\*   3. The caller that ends the last window wakes the waiting thread when no
\*      thread is serving any more. The wake is kept if the thread is not
\*      asleep yet, so it is never lost. There is one wake: it wakes one
\*      thread.
\*   4. Only the thread that leaves last waits. A thread learns that it is the
\*      last in the same step in which it counts itself out, so two threads
\*      that leave together never both wait for the one wake.
\*   5. A caller that gives up waiting for room throws its job away before
\*      its window ends, so what the job holds is gone when the last thread
\*      says "stopped".
\*
\* crates/foundation/workers/src/pool/blocking.rs: Blocking::spawn
\* (through Blocking::admit_slot and Blocking::push_admitted) is the
\* caller, Admitted is its window, Blocking::admit_ended ends the window and
\* wakes, Blocking::serve and Blocking::count_out are a thread,
\* Blocking::close closes, Blocking::stopped is the word "stopped" of all.

\* Numbers and sets of a known size.
EXTENDS Naturals, FiniteSets

\* Callers: the names of the callers.
\* Threads: the names of the helper threads.
\* Room: how many jobs fit in the queue.
\* WaitForWindows: TRUE keeps guard 1, FALSE lets the last thread stop while a
\*   caller is in its window.
\* GivingUpEndsWindow: TRUE keeps guard 2, FALSE leaves a caller that gave up
\*   counted for ever.
\* WakeAtLastWindow: TRUE keeps guard 3, FALSE never wakes the thread.
\* OnlyLastWaits: TRUE keeps guard 4, FALSE lets a thread count itself out
\*   first and look afterwards whether any thread is left.
\* GivingUpDropsJobFirst: TRUE keeps guard 5, FALSE ends the window of a
\*   caller that gave up while it still holds its job.
CONSTANTS Callers, Threads, Room, WaitForWindows, GivingUpEndsWindow, WakeAtLastWindow, OnlyLastWaits, GivingUpDropsJobFirst

\* closing: TRUE once the pool was told to stop.
\* thread: what each helper thread does: "serving" (takes jobs), "running" (in
\*   a job), "left" (left its loop, not counted out yet), "counted" (counted
\*   itself out and has not looked yet whether a thread is left; only without
\*   guard 4), "last" (the one that throws away what is queued and waits for
\*   the callers in their windows), "asleep" (waits for the wake), "stopped"
\*   (said it).
\* live: how many threads have not counted themselves out yet.
\* queue: how many jobs wait in the queue.
\* caller: where each caller is: "away" (not started), "entered" (counted in,
\*   has not looked yet whether the pool is closing), "waiting" (saw it open,
\*   waits for room, its job in its hands), "pushed" (its job is in the
\*   queue, it has not left its window yet), "dropping" (gave up, its window
\*   ended, its job still in its hands; only without guard 5), "done".
\* windows: how many callers are counted as being in their window.
\* wake: TRUE while a wake is kept for a waiting thread.
VARIABLES closing, thread, live, queue, caller, windows, wake

\* All variables together, for "nothing else changes".
vars == <<closing, thread, live, queue, caller, windows, wake>>

\* TRUE when no thread serves any more: every thread counted itself out.
NoThreadServes == live = 0

\* TRUE when every thread said "stopped": the pool's stop has its word.
AllStopped == \A t \in Threads : thread[t] = "stopped"

\* At the start the pool is open, every thread serves and is counted, the
\* queue is empty and no caller has started.
Init == /\ closing = FALSE
        /\ thread = [t \in Threads |-> "serving"]
        /\ live = Cardinality(Threads)
        /\ queue = 0
        /\ caller = [c \in Callers |-> "away"]
        /\ windows = 0
        /\ wake = FALSE

\* What ending one window does to the count and the wake: the count goes down
\* by one, and the caller that brings it to zero leaves a wake when no thread
\* serves any more (guard 3).
EndWindow == /\ windows' = windows - 1
             /\ wake' = IF WakeAtLastWindow /\ windows = 1 /\ NoThreadServes THEN TRUE ELSE wake

\* A caller starts: it is counted into its window before it looks at anything.
Enter(c) == /\ caller[c] = "away"
            /\ caller' = [caller EXCEPT ![c] = "entered"]
            /\ windows' = windows + 1
            /\ UNCHANGED <<closing, thread, live, queue, wake>>

\* The caller looks whether the pool is closing. If it is, the caller is
\* refused and its window ends. If not, it goes on to wait for room.
Look(c) == /\ caller[c] = "entered"
           /\ IF closing
                 THEN /\ caller' = [caller EXCEPT ![c] = "done"]
                      /\ EndWindow
                 ELSE /\ caller' = [caller EXCEPT ![c] = "waiting"]
                      /\ UNCHANGED <<windows, wake>>
           /\ UNCHANGED <<closing, thread, live, queue>>

\* The caller got room and puts its job in the queue.
Push(c) == /\ caller[c] = "waiting"
           /\ queue < Room
           /\ queue' = queue + 1
           /\ caller' = [caller EXCEPT ![c] = "pushed"]
           /\ UNCHANGED <<closing, thread, live, windows, wake>>

\* The caller gives up waiting for room. With guard 2 its window ends; without
\* it the caller stays counted for ever. With guard 5 its job is thrown away
\* before the window ends, so the caller is done in this one step; without it
\* the window ends first and the caller still holds the job.
GiveUp(c) == /\ caller[c] = "waiting"
             /\ caller' = [caller EXCEPT ![c] = IF GivingUpDropsJobFirst THEN "done" ELSE "dropping"]
             /\ IF GivingUpEndsWindow THEN EndWindow ELSE UNCHANGED <<windows, wake>>
             /\ UNCHANGED <<closing, thread, live, queue>>

\* Without guard 5: the caller that gave up throws its job away, after its
\* window ended.
DropJob(c) == /\ caller[c] = "dropping"
              /\ caller' = [caller EXCEPT ![c] = "done"]
              /\ UNCHANGED <<closing, thread, live, queue, windows, wake>>

\* The caller that pushed leaves. If no thread serves any more, nobody will
\* run what is queued, so the caller throws the queued jobs away itself. Then
\* its window ends.
Leave(c) == /\ caller[c] = "pushed"
            /\ queue' = IF NoThreadServes THEN 0 ELSE queue
            /\ caller' = [caller EXCEPT ![c] = "done"]
            /\ EndWindow
            /\ UNCHANGED <<closing, thread, live>>

\* The pool is told to stop.
Close == /\ ~closing
         /\ closing' = TRUE
         /\ UNCHANGED <<thread, live, queue, caller, windows, wake>>

\* A thread takes a job from the queue and runs it.
Take(t) == /\ thread[t] = "serving"
           /\ queue > 0
           /\ queue' = queue - 1
           /\ thread' = [thread EXCEPT ![t] = "running"]
           /\ UNCHANGED <<closing, live, caller, windows, wake>>

\* The job returns and the thread serves again.
Finish(t) == /\ thread[t] = "running"
             /\ thread' = [thread EXCEPT ![t] = "serving"]
             /\ UNCHANGED <<closing, live, queue, caller, windows, wake>>

\* The pool is closing and the queue is empty: the thread leaves its loop.
LeaveLoop(t) == /\ thread[t] = "serving"
                /\ closing
                /\ queue = 0
                /\ thread' = [thread EXCEPT ![t] = "left"]
                /\ UNCHANGED <<closing, live, queue, caller, windows, wake>>

\* The thread counts itself out. With guard 4 it learns in this same step
\* whether it was the last one counted: the last goes on to wait for the
\* callers, every other says "stopped" at once. Without guard 4 it only counts
\* itself out here and looks later.
CountOut(t) == /\ thread[t] = "left"
               /\ live' = live - 1
               /\ thread' = [thread EXCEPT ![t] = IF OnlyLastWaits
                                                    THEN (IF live = 1 THEN "last" ELSE "stopped")
                                                    ELSE "counted"]
               /\ UNCHANGED <<closing, queue, caller, windows, wake>>

\* Without guard 4: the thread looks whether any thread is still counted. If
\* none is, it takes itself for the last one. Two threads that counted
\* themselves out one after the other can both find none.
LookForOthers(t) == /\ thread[t] = "counted"
                    /\ thread' = [thread EXCEPT ![t] = IF live = 0 THEN "last" ELSE "stopped"]
                    /\ UNCHANGED <<closing, live, queue, caller, windows, wake>>

\* The last thread finds jobs a caller queued after the threads left, and
\* throws them away: nobody is left to run them.
Drain(t) == /\ thread[t] = "last"
            /\ queue > 0
            /\ queue' = 0
            /\ UNCHANGED <<closing, thread, live, caller, windows, wake>>

\* The last thread says "stopped". With guard 1 only when the queue is empty
\* and no caller is in its window.
SayStopped(t) == /\ thread[t] = "last"
                 /\ queue = 0
                 /\ (WaitForWindows => windows = 0)
                 /\ thread' = [thread EXCEPT ![t] = "stopped"]
                 /\ UNCHANGED <<closing, live, queue, caller, windows, wake>>

\* A caller is still in its window, so the last thread waits. A wake that was
\* kept is used up at once and the thread looks again; otherwise it falls
\* asleep.
Wait(t) == /\ thread[t] = "last"
           /\ queue = 0
           /\ WaitForWindows
           /\ windows > 0
           /\ IF wake THEN /\ wake' = FALSE
                           /\ UNCHANGED thread
                      ELSE /\ thread' = [thread EXCEPT ![t] = "asleep"]
                           /\ UNCHANGED wake
           /\ UNCHANGED <<closing, live, queue, caller, windows>>

\* The wake arrives at one sleeping thread, which uses it up and looks again.
WakeUp(t) == /\ thread[t] = "asleep"
             /\ wake
             /\ wake' = FALSE
             /\ thread' = [thread EXCEPT ![t] = "last"]
             /\ UNCHANGED <<closing, live, queue, caller, windows>>

\* Every step is one of the actions above.
Next == \/ \E c \in Callers : Enter(c) \/ Look(c) \/ Push(c) \/ GiveUp(c) \/ DropJob(c) \/ Leave(c)
        \/ Close
        \/ \E t \in Threads : \/ Take(t)
                              \/ Finish(t)
                              \/ LeaveLoop(t)
                              \/ CountOut(t)
                              \/ LookForOthers(t)
                              \/ Drain(t)
                              \/ SayStopped(t)
                              \/ Wait(t)
                              \/ WakeUp(t)

\* The system: it starts at Init and every step is a Next step or changes nothing.
Spec == Init /\ [][Next]_vars

\* The same system, with the promise that whoever can take a step keeps
\* getting the chance: each thread works, and a caller that started goes on
\* until it has left. A caller that waits for room either gets room or gives
\* up; nothing promises which. Nothing promises that a caller starts, or that
\* the pool is ever told to stop.
SpecLive == /\ Spec
            /\ \A t \in Threads : WF_vars(Take(t))
            /\ \A t \in Threads : WF_vars(Finish(t))
            /\ \A t \in Threads : WF_vars(LeaveLoop(t))
            /\ \A t \in Threads : WF_vars(CountOut(t))
            /\ \A t \in Threads : WF_vars(LookForOthers(t))
            /\ \A t \in Threads : WF_vars(Drain(t))
            /\ \A t \in Threads : WF_vars(SayStopped(t))
            /\ \A t \in Threads : WF_vars(Wait(t))
            /\ \A t \in Threads : WF_vars(WakeUp(t))
            /\ \A c \in Callers : WF_vars(Look(c))
            /\ \A c \in Callers : WF_vars(Push(c) \/ GiveUp(c))
            /\ \A c \in Callers : WF_vars(DropJob(c))
            /\ \A c \in Callers : WF_vars(Leave(c))

\* Promise: once every thread said "stopped", no job is in the queue and no
\* caller that gave up still holds one, so nothing a job holds outlives the
\* stop.
INV_NoJobLeftOnceStopped == AllStopped => /\ queue = 0
                                          /\ \A c \in Callers : caller[c] # "dropping"

\* Promise: a pool that was told to stop gets the word "stopped" from every
\* thread, also when a caller gave up waiting for room and when threads leave
\* together.
PROP_StopEnds == closing ~> AllStopped
====
