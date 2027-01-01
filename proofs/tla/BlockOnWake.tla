---- MODULE BlockOnWake ----
\* The story, in plain words.
\*
\* A plain thread waits for the result of a task by "blocking on" it: it asks the
\* task's future "are you done?" (a poll). If the answer is "not yet", the future
\* keeps a small bell (a waker) and the thread goes to sleep. Whoever finishes the
\* task rings the bell, and the thread wakes up and asks again.
\*
\* Each thread owns one little ticket for sleeping, the park token. Ringing the
\* bell puts the ticket in the thread's hand; going to sleep spends it: with the
\* ticket in hand a thread does not sleep at all, it just spends the ticket and
\* carries on.
\*
\* Who acts: the waiting thread, and the task that finishes and rings the bell.
\*
\* What can happen: while the waiting thread is still inside the poll (the future
\* said "not yet" but the thread has not gone to sleep), the task finishes and
\* rings the bell. The ticket is now in the thread's hand. The code inside that
\* same poll may sleep for its own reasons (regolith's commit path sleeps while
\* another thread syncs the log); that sleep spends the ticket. Back from the poll,
\* the thread finds no ticket and no reason to wake, and sleeps for ever, although
\* the task is done and the bell was rung. This is the hang of issue 4517.
\*
\* What must never happen: the task is done and the thread sleeps for ever. And a
\* thread that was given a deadline must stop at it, also when the task never
\* finishes and keeps ringing the thread's bell itself, so the thread never sleeps.
\*
\* The guards:
\*   1. The thread keeps its own note, "the bell rang", next to the ticket, and
\*      goes to sleep only while the note is empty. A spent ticket does not lose
\*      the note.
\*   2. The thread reads the note and wipes it in one step, when it goes to
\*      sleep, and never wipes it after a poll: a ring that comes during the poll
\*      leaves a note that is still there when the poll ends.
\*   3. The bell writes the note first and hands over the ticket second: a thread
\*      woken by the ticket always finds the note.
\*   4. A thread with a deadline looks at the clock after every poll that said
\*      "not yet", not only before it sleeps: a task that rings its own bell
\*      never lets the thread sleep, and would run past the deadline.
\*
\* Rust anchors: `park_loop`, `Unpark::wake_by_ref` in
\* crates/foundation/workers/src/completion.rs.

\* crates/foundation/workers/src/completion.rs: park_loop is the waiting thread
\* (Start is its poll, Return the poll saying "not yet", Wait its wake-flag
\* check and Park its sleep), Unpark::wake_by_ref is the bell (RingFirst and
\* RingSecond), and the future's completion is Complete.

\* Numbers and sets of a known size.
EXTENDS Naturals

\* NoteOfItsOwn: TRUE keeps guard 1, FALSE leaves the thread with the ticket only.
\* ConsumeOnRead: TRUE keeps guard 2, FALSE wipes the note after the poll.
\* NoteBeforeTicket: TRUE keeps guard 3, FALSE hands over the ticket first.
\* DeadlineAfterPoll: TRUE keeps guard 4, FALSE looks at the clock only before
\*   sleeping.
\* InnerParks: how many times the code inside one poll may sleep for its own
\*   reasons (and so spend a ticket).
\* HasDeadline: TRUE when the thread was given a deadline, which then passes.
\* SelfWake: TRUE when the future may ring the thread's bell during its own poll.
\* TaskCompletes: FALSE when the task never finishes.
\* StrayToken: TRUE when the thread starts with a park token left over from a
\*   nested park, with no note or bell ring behind it.
CONSTANTS NoteOfItsOwn, ConsumeOnRead, NoteBeforeTicket, DeadlineAfterPoll, InnerParks,
          HasDeadline, SelfWake, TaskCompletes, StrayToken

\* pc: where the waiting thread is: "start" (about to poll), "registered" (the
\*   poll said "not yet" and left its bell with the future, still inside the poll),
\*   "waiting" (the poll ended, the thread looks for a reason to go on),
\*   "parking" (the wake flag was read empty and the thread is about to sleep),
\*   "asleep", "finished", "timedout" (the deadline passed).
\* done: TRUE once the task finished.
\* bell: TRUE while the future holds the thread's bell.
\* owed: what the finishing task still has to do for its ring: "none", "first"
\*   (the first of the two writes), "second".
\* note: the thread's own note "the bell rang".
\* ticket: the park token.
\* inner: how many times the code inside the poll slept for its own reasons.
\* late: TRUE once the thread's deadline passed.
VARIABLES pc, done, bell, owed, note, ticket, inner, late

\* All variables together, for "nothing else changes".
vars == <<pc, done, bell, owed, note, ticket, inner, late>>

\* At the start the thread is about to poll, nothing is done, no bell is kept, no
\* ring is owed, and the thread has neither note nor ticket unless a stray park
\* token was left behind.
Init == /\ pc = "start"
        /\ done = FALSE
        /\ bell = FALSE
        /\ owed = "none"
        /\ note = FALSE
        /\ ticket = StrayToken
        /\ inner = 0
        /\ late = FALSE

\* The thread polls. The future answers "done" or, when it is not, keeps the
\* thread's bell and the thread stays inside the poll.
Start == /\ pc = "start"
         /\ IF done THEN /\ pc' = "finished"
                         /\ UNCHANGED bell
                    ELSE /\ pc' = "registered"
                         /\ bell' = TRUE
         /\ UNCHANGED <<done, owed, note, ticket, inner, late>>

\* The code inside the poll goes to sleep for its own reasons. With the ticket in
\* hand it returns at once and the ticket is spent. Without a ticket it sleeps
\* until its own reason ends; that is not a step here, since it does not touch
\* the ticket.
InnerPark == /\ pc = "registered"
             /\ inner < InnerParks
             /\ ticket
             /\ ticket' = FALSE
             /\ inner' = inner + 1
             /\ UNCHANGED <<pc, done, bell, owed, note, late>>

\* The future rings the thread's bell itself, during its own poll, and stays
\* pending: it wants to be polled again at once.
SelfRing == /\ SelfWake
            /\ pc = "registered"
            /\ note' = TRUE
            /\ ticket' = TRUE
            /\ UNCHANGED <<pc, done, bell, owed, inner, late>>

\* The deadline passes.
Expire == /\ HasDeadline
          /\ ~late
          /\ late' = TRUE
          /\ UNCHANGED <<pc, done, bell, owed, note, ticket, inner>>

\* The poll ends with "not yet". With guard 4 the thread looks at the clock now
\* and stops when the deadline passed. Without guard 2 the thread wipes the note
\* now, after the poll, and a ring that came during it is forgotten.
Return == /\ pc = "registered"
          /\ pc' = IF HasDeadline /\ late /\ DeadlineAfterPoll THEN "timedout" ELSE "waiting"
          /\ IF ConsumeOnRead THEN UNCHANGED note ELSE note' = FALSE
          /\ UNCHANGED <<done, bell, owed, ticket, inner, late>>

\* The wake check: the thread reads the wake flag and takes it empty (the swap
\* in park_loop), then decides whether to poll again, stop at the deadline, or
\* go on to park. With guard 1 the note is the flag; a leftover park ticket is
\* not a wake and is only spent by Park, so a stray token cannot make the loop
\* poll again. Without guard 1 the thread has only the ticket and takes it as
\* the wake. The read and the park are separate steps, so a ring or a deadline
\* that lands in between is modeled.
Wait == /\ pc = "waiting"
        /\ IF NoteOfItsOwn
              THEN IF note THEN /\ pc' = "start"
                                /\ note' = IF ConsumeOnRead THEN FALSE ELSE note
                                /\ UNCHANGED ticket
                   ELSE IF HasDeadline /\ late THEN /\ pc' = "timedout"
                                                  /\ UNCHANGED <<ticket, note>>
                   ELSE /\ pc' = "parking"
                        /\ UNCHANGED <<ticket, note>>
              ELSE IF ticket THEN /\ ticket' = FALSE
                                  /\ pc' = "start"
                                  /\ UNCHANGED note
                   ELSE IF HasDeadline /\ late THEN /\ pc' = "timedout"
                                                  /\ UNCHANGED <<ticket, note>>
                   ELSE /\ pc' = "parking"
                        /\ UNCHANGED <<ticket, note>>
        /\ UNCHANGED <<done, bell, owed, inner, late>>

\* The thread parks: with a ticket in hand (a wake landed after Wait read the
\* flag empty, or a stray token was left by a nested park) the park returns at
\* once and the thread checks the wake flag again (with guard 1 off it polls
\* again); without one it falls asleep until a ticket or its deadline wakes it.
Park == /\ pc = "parking"
        /\ IF ticket THEN /\ ticket' = FALSE
                           /\ pc' = IF NoteOfItsOwn THEN "waiting" ELSE "start"
                        ELSE /\ pc' = "asleep"
                             /\ UNCHANGED ticket
        /\ UNCHANGED <<done, bell, owed, note, inner, late>>

\* A ticket arrives at the sleeping thread: it spends it and looks again.
WakeUp == /\ pc = "asleep"
          /\ ticket
          /\ ticket' = FALSE
          /\ pc' = IF NoteOfItsOwn THEN "waiting" ELSE "start"
          /\ UNCHANGED <<done, bell, owed, note, inner, late>>

\* The sleeping thread was given a deadline, and its sleep ends when it passes: it
\* looks again.
TimeoutWake == /\ pc = "asleep"
               /\ HasDeadline
               /\ late
               /\ pc' = IF NoteOfItsOwn THEN "waiting" ELSE "start"
               /\ UNCHANGED <<done, bell, owed, note, ticket, inner, late>>

\* The task finishes, when it ever does. If the future holds the thread's bell,
\* the ring is owed.
Complete == /\ TaskCompletes
            /\ ~done
            /\ done' = TRUE
            /\ owed' = IF bell THEN "first" ELSE "none"
            /\ bell' = FALSE
            /\ UNCHANGED <<pc, note, ticket, inner, late>>

\* The first of the bell's two writes: the note with guard 3, the ticket without.
RingFirst == /\ owed = "first"
             /\ IF NoteBeforeTicket THEN note' = TRUE /\ UNCHANGED ticket
                                    ELSE ticket' = TRUE /\ UNCHANGED note
             /\ owed' = "second"
             /\ UNCHANGED <<pc, done, bell, inner, late>>

\* The second of the bell's two writes.
RingSecond == /\ owed = "second"
              /\ IF NoteBeforeTicket THEN ticket' = TRUE /\ UNCHANGED note
                                     ELSE note' = TRUE /\ UNCHANGED ticket
              /\ owed' = "none"
              /\ UNCHANGED <<pc, done, bell, inner, late>>

\* Every step is one of the actions above.
Next == \/ Start
        \/ InnerPark
        \/ SelfRing
        \/ Expire
        \/ Return
        \/ Wait
        \/ Park
        \/ WakeUp
        \/ TimeoutWake
        \/ Complete
        \/ RingFirst
        \/ RingSecond

\* The system: it starts at Init and every step is a Next step or changes nothing.
Spec == Init /\ [][Next]_vars

\* The same system, with the promise that whoever can take a step keeps getting the
\* chance. Nothing promises that the code inside the poll sleeps, that the future
\* rings its own bell, or that the deadline passes.
SpecLive == /\ Spec
            /\ WF_vars(Start)
            /\ WF_vars(Return)
            /\ WF_vars(Wait)
            /\ WF_vars(Park)
            /\ WF_vars(WakeUp)
            /\ WF_vars(TimeoutWake)
            /\ WF_vars(Complete)
            /\ WF_vars(RingFirst)
            /\ WF_vars(RingSecond)

\* Promise: the thread ends only with the task done, or with its deadline passed.
INV_FinishedMeansDone == /\ pc = "finished" => done
                         /\ pc = "timedout" => late

\* Promise: once the task is done, the thread finishes, however the ring and the
\* code inside the poll interleave. Checked with no deadline.
PROP_BlockOnFinishes == done ~> pc = "finished"

\* Promise: once the deadline passed, the thread stops, also when the task never
\* finishes and the future rings its own bell.
PROP_DeadlineEnds == late ~> pc \in {"finished", "timedout"}
====
