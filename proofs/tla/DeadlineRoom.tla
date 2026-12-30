---- MODULE DeadlineRoom ----
\* The story, in plain words.
\*
\* A caller that is not a worker hands a worker a job and waits for its answer,
\* but only up to a limit. Something has to wake it when the limit passes: a
\* timer, which runs on a worker too. This model follows one worker. It has room
\* for so many jobs and timers at once, and each keeps its place until it is
\* finished.
\*
\* Who acts: the callers, the jobs they hand over, and the timers.
\*
\* What can happen: a job never finishes. Nobody can promise it does, which is
\* why there is a limit. Its caller stops waiting, and the job keeps its place.
\* A caller whose job still waits for a place when the limit passes takes the job
\* back.
\*
\* What must never happen: a caller waits for ever, because jobs took the place
\* its own timer needed; or a place is lost, held by a timer nobody needs.
\*
\* The guards:
\*   - PlaceFirst: a caller takes its timer's place before it hands its job over,
\*     and sets the timer there only when it has to wait;
\*   - GivesBack: once a caller has ended, its timer ends too, and gives its place
\*     back.
\*
\* What this does not cover. Jobs handed over without a limit can fill the worker,
\* and a caller then waits for its timer's place until one ends. And with several
\* workers, all full, a caller waits for a place on one of them, and stays there
\* when another worker has one first.
\*
\* crates/foundation/workers/src/pool/deadline.rs timeout_on is a caller:
\* Place::reserve takes the place and Place::timer sets the timer in it.
\* crates/foundation/workers/src/pool/mod.rs Pool::admit_blocking finds the place.

\* Counting, and the size of a set.
EXTENDS Naturals, FiniteSets

\* Callers: the callers, each with one job. Room: the places for jobs and timers
\* together. PlaceFirst, GivesBack: TRUE keeps that guard, FALSE removes it.
CONSTANTS Callers, Room, PlaceFirst, GivesBack

\* caller: where each caller is. "start": it has done nothing. "placed": it holds a
\* place for its timer. "waits": its job is handed over. "ended": it has its answer,
\* or was told the limit passed.
\* timer: whether each caller's timer holds a place.
\* job: where each job is. "none": not handed over, or taken back. "queued": it waits
\* for a place. "runs": it has one. "done": it is finished and gave its place back.
VARIABLES caller, timer, job

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<caller, timer, job>>

\* At the start nobody holds anything.
Init == /\ caller = [c \in Callers |-> "start"]
        /\ timer = [c \in Callers |-> FALSE]
        /\ job = [c \in Callers |-> "none"]

\* How many places are taken: by running jobs and by timers.
Held == Cardinality({c \in Callers : job[c] = "runs"}) + Cardinality({c \in Callers : timer[c]})

\* The caller takes a place for its timer. With the guard this comes first;
\* without it, only once the job is handed over and the caller has to wait.
TakePlace(c) == /\ caller[c] = (IF PlaceFirst THEN "start" ELSE "waits")
                /\ ~timer[c]
                /\ Held < Room
                /\ timer' = [timer EXCEPT ![c] = TRUE]
                /\ caller' = [caller EXCEPT ![c] = IF PlaceFirst THEN "placed" ELSE "waits"]
                \* The jobs do not move.
                /\ UNCHANGED job

\* The caller hands its job over, which waits for a place of its own.
HandOver(c) == /\ caller[c] = (IF PlaceFirst THEN "placed" ELSE "start")
               /\ caller' = [caller EXCEPT ![c] = "waits"]
               /\ job' = [job EXCEPT ![c] = "queued"]
               \* The timers do not move.
               /\ UNCHANGED timer

\* A job gets its place.
Start(c) == /\ job[c] = "queued"
            /\ Held < Room
            /\ job' = [job EXCEPT ![c] = "runs"]
            \* Nothing else changes.
            /\ UNCHANGED <<caller, timer>>

\* A job finishes and gives its place back. Nothing promises that it ever does.
Finish(c) == /\ job[c] = "runs"
             /\ job' = [job EXCEPT ![c] = "done"]
             \* Its caller has yet to see it.
             /\ UNCHANGED <<caller, timer>>

\* The caller ends. A job that never got a place is taken back; one that runs goes
\* on. The timer still holds its place: its worker has yet to end it.
End(c) == /\ caller' = [caller EXCEPT ![c] = "ended"]
          /\ UNCHANGED timer
          /\ job' = [job EXCEPT ![c] = IF @ = "queued" THEN "none" ELSE @]

\* The caller sees that its job is done.
Answer(c) == /\ caller[c] = "waits"
             /\ job[c] = "done"
             /\ End(c)

\* The limit passes, and the timer tells the caller.
Fire(c) == /\ caller[c] = "waits"
           /\ timer[c]
           /\ End(c)

\* The worker ends the timer of a caller that has ended, and its place is free.
GiveBack(c) == /\ GivesBack
               /\ caller[c] = "ended"
               /\ timer[c]
               /\ timer' = [timer EXCEPT ![c] = FALSE]
               \* Nothing else changes.
               /\ UNCHANGED <<caller, job>>

\* One step of the system: one caller, job or timer does one thing.
Next == \E c \in Callers : \/ TakePlace(c)
                           \/ HandOver(c)
                           \/ Start(c)
                           \/ Finish(c)
                           \/ Answer(c)
                           \/ Fire(c)
                           \/ GiveBack(c)

\* The whole behaviour: start as in Init, then take steps (or stand still). A caller
\* that can go on does so in the end, and one that keeps finding places free takes
\* one. A timer that is set fires in the end. No such promise is made about a job
\* finishing.
Spec == /\ Init
        /\ [][Next]_vars
        \* A place that comes free again and again is taken in the end.
        /\ \A c \in Callers : SF_vars(TakePlace(c))
        \* A caller that can hand its job over does.
        /\ \A c \in Callers : WF_vars(HandOver(c))
        \* A caller sees an answer that is there.
        /\ \A c \in Callers : WF_vars(Answer(c))
        \* A timer fires.
        /\ \A c \in Callers : WF_vars(Fire(c))
        \* The worker ends a timer nobody waits for.
        /\ \A c \in Callers : WF_vars(GiveBack(c))

\* Promise: no more places are taken than there are.
INV_Bounded == Held <= Room

\* Promise: jobs under a limit never take every place, so one is left, or comes
\* free, for the next timer.
INV_JobsLeaveRoom == Cardinality({c \in Callers : job[c] = "runs"}) < Room

\* Promise: the place of a caller that ended comes free.
LIVE_NoPlaceLost == \A c \in Callers : (caller[c] = "ended") ~> ~timer[c]

\* Promise: every caller ends, whatever the jobs do.
LIVE_EveryWaitEnds == \A c \in Callers : <>(caller[c] = "ended")

====
