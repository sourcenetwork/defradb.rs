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
\* What must never happen: the task is done and the thread sleeps for ever.
\*
\* The guards:
\*   1. The thread keeps its own note, "the bell rang", next to the ticket, and
\*      goes to sleep only while the note is empty. A spent ticket does not lose
\*      the note.
\*   2. The thread wipes the note before it polls, not after: a ring that comes
\*      during the poll leaves a note that is still there when the poll ends.
\*   3. The bell writes the note first and hands over the ticket second: a thread
\*      woken by the ticket always finds the note.
\*
\* crates/foundation/workers/src/completion.rs: park_loop is the waiting thread
\* (Start is its poll, Return the poll saying "not yet", Wait its sleep),
\* Unpark::wake_by_ref is the bell (SetNote and HandTicket), and the future's
\* completion is Complete.

\* Numbers and sets of a known size.
EXTENDS Naturals

\* NoteOfItsOwn: TRUE keeps guard 1, FALSE leaves the thread with the ticket only.
\* WipeBeforePoll: TRUE keeps guard 2, FALSE wipes the note after the poll.
\* NoteBeforeTicket: TRUE keeps guard 3, FALSE hands over the ticket first.
\* InnerParks: how many times the code inside one poll may sleep for its own
\*   reasons (and so spend a ticket).
CONSTANTS NoteOfItsOwn, WipeBeforePoll, NoteBeforeTicket, InnerParks

\* pc: where the waiting thread is: "start" (about to poll), "registered" (the
\*   poll said "not yet" and left its bell with the future, still inside the poll),
\*   "waiting" (the poll ended, the thread looks for a reason to go on),
\*   "asleep", "finished".
\* done: TRUE once the task finished.
\* bell: TRUE while the future holds the thread's bell.
\* owed: what the finishing task still has to do for its ring: "none", "first"
\*   (the first of the two writes), "second".
\* note: the thread's own note "the bell rang".
\* ticket: the park token.
\* inner: how many times the code inside the poll slept for its own reasons.
VARIABLES pc, done, bell, owed, note, ticket, inner

\* All variables together, for "nothing else changes".
vars == <<pc, done, bell, owed, note, ticket, inner>>

\* At the start the thread is about to poll, nothing is done, no bell is kept, no
\* ring is owed, and the thread has neither note nor ticket.
Init == /\ pc = "start"
        /\ done = FALSE
        /\ bell = FALSE
        /\ owed = "none"
        /\ note = FALSE
        /\ ticket = FALSE
        /\ inner = 0

\* The thread polls. With guard 2 it wipes the note first. The future answers
\* "done" or, when it is not, keeps the thread's bell and the thread stays inside
\* the poll.
Start == /\ pc = "start"
         /\ IF WipeBeforePoll THEN note' = FALSE ELSE UNCHANGED note
         /\ IF done THEN /\ pc' = "finished"
                         /\ UNCHANGED bell
                    ELSE /\ pc' = "registered"
                         /\ bell' = TRUE
         /\ UNCHANGED <<done, owed, ticket, inner>>

\* The code inside the poll goes to sleep for its own reasons. With the ticket in
\* hand it returns at once and the ticket is spent. Without a ticket it sleeps
\* until its own reason ends; that is not a step here, since it does not touch
\* the ticket.
InnerPark == /\ pc = "registered"
             /\ inner < InnerParks
             /\ ticket
             /\ ticket' = FALSE
             /\ inner' = inner + 1
             /\ UNCHANGED <<pc, done, bell, owed, note>>

\* The poll ends with "not yet". Without guard 2 the thread wipes the note now,
\* after the poll, and a ring that came during it is forgotten.
Return == /\ pc = "registered"
          /\ pc' = "waiting"
          /\ IF WipeBeforePoll THEN UNCHANGED note ELSE note' = FALSE
          /\ UNCHANGED <<done, bell, owed, ticket, inner>>

\* The thread looks for a reason to go on. With guard 1: a note means poll again;
\* without a note a ticket is spent and it looks again; without either it falls
\* asleep. Without guard 1 only the ticket counts: it spends it and polls again,
\* or falls asleep.
Wait == /\ pc = "waiting"
        /\ IF NoteOfItsOwn
              THEN IF note THEN /\ pc' = "start"
                                /\ UNCHANGED ticket
                   ELSE IF ticket THEN /\ ticket' = FALSE
                                       /\ UNCHANGED pc
                        ELSE /\ pc' = "asleep"
                             /\ UNCHANGED ticket
              ELSE IF ticket THEN /\ ticket' = FALSE
                                  /\ pc' = "start"
                   ELSE /\ pc' = "asleep"
                        /\ UNCHANGED ticket
        /\ UNCHANGED <<done, bell, owed, note, inner>>

\* A ticket arrives at the sleeping thread: it spends it and looks again.
WakeUp == /\ pc = "asleep"
          /\ ticket
          /\ ticket' = FALSE
          /\ pc' = IF NoteOfItsOwn THEN "waiting" ELSE "start"
          /\ UNCHANGED <<done, bell, owed, note, inner>>

\* The task finishes. If the future holds the thread's bell, the ring is owed.
Complete == /\ ~done
            /\ done' = TRUE
            /\ owed' = IF bell THEN "first" ELSE "none"
            /\ bell' = FALSE
            /\ UNCHANGED <<pc, note, ticket, inner>>

\* The first of the bell's two writes: the note with guard 3, the ticket without.
RingFirst == /\ owed = "first"
             /\ IF NoteBeforeTicket THEN note' = TRUE /\ UNCHANGED ticket
                                    ELSE ticket' = TRUE /\ UNCHANGED note
             /\ owed' = "second"
             /\ UNCHANGED <<pc, done, bell, inner>>

\* The second of the bell's two writes.
RingSecond == /\ owed = "second"
              /\ IF NoteBeforeTicket THEN ticket' = TRUE /\ UNCHANGED note
                                     ELSE note' = TRUE /\ UNCHANGED ticket
              /\ owed' = "none"
              /\ UNCHANGED <<pc, done, bell, inner>>

\* Every step is one of the actions above.
Next == \/ Start
        \/ InnerPark
        \/ Return
        \/ Wait
        \/ WakeUp
        \/ Complete
        \/ RingFirst
        \/ RingSecond

\* The system: it starts at Init and every step is a Next step or changes nothing.
Spec == Init /\ [][Next]_vars

\* The same system, with the promise that whoever can take a step keeps getting the
\* chance. Nothing promises that the code inside the poll sleeps.
SpecLive == /\ Spec
            /\ WF_vars(Start)
            /\ WF_vars(Return)
            /\ WF_vars(Wait)
            /\ WF_vars(WakeUp)
            /\ WF_vars(Complete)
            /\ WF_vars(RingFirst)
            /\ WF_vars(RingSecond)

\* Promise: the thread ends only with the task done.
INV_FinishedMeansDone == pc = "finished" => done

\* Promise: once the task is done, the thread finishes, however the ring and the
\* code inside the poll interleave.
PROP_BlockOnFinishes == done ~> pc = "finished"
====
