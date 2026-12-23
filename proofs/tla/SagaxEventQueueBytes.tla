---- MODULE SagaxEventQueueBytes ----
\* The story, in plain words.
\*
\* A node keeps a short queue of notes about the query shapes it prepared. The
\* notes differ in size, so the queue has a limit in bytes, and the node keeps
\* one running number: the bytes it has set aside for notes.
\*
\* Who acts: writers, which each add one note, and one reader, which takes
\* notes out. They run at the same time on different threads.
\*
\* What can happen: two writers arrive together while the queue is nearly full.
\* A writer that finds no room throws the oldest note away to make room.
\*
\* What must never happen: the bytes set aside go over the limit, or the queue
\* holds more bytes than were set aside for it.
\*
\* The guard: a writer checks for room and sets its bytes aside in ONE step.
\* Without the guard a writer looks at the running number first and adds to it
\* later, and two writers that looked at the same number both add.
\*
\* crates/engine/query/src/sagax_bridge/mod.rs PincPlanDisseminator::push_bounded
\* is the writer, and PincPlanDisseminator::drain_events is the reader.

\* Numbers and the size of a set are needed below.
EXTENDS Naturals, FiniteSets

\* Writers: the writers. Size: the bytes of one note. Limit: the byte limit of
\* the queue. Atomic: TRUE keeps the guard, FALSE removes it.
CONSTANTS Writers, Size, Limit, Atomic

\* aside: the running number, the bytes set aside. queue: the writers whose note
\* is in the queue now. at: where each writer is in its work. saw: the running
\* number a writer last looked at (used only without the guard). taken: notes
\* the reader took out and has not yet given their bytes back for.
VARIABLES aside, queue, at, saw, taken

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<aside, queue, at, saw, taken>>

\* At the start nothing is set aside, the queue is empty, every writer is about
\* to start, no writer has looked at anything, and the reader holds nothing.
Init == /\ aside = 0
        /\ queue = {}
        /\ at = [w \in Writers |-> "start"]
        /\ saw = [w \in Writers |-> 0]
        /\ taken = 0

\* The number a writer decides on: the live running number with the guard, the
\* number it looked at earlier without it.
Basis(w) == IF Atomic THEN aside ELSE saw[w]

\* Without the guard only: a writer looks at the running number and remembers it.
Look(w) == /\ ~Atomic
           \* The writer is about to start.
           /\ at[w] = "start"
           \* It remembers the number it sees.
           /\ saw' = [saw EXCEPT ![w] = aside]
           \* It has now looked.
           /\ at' = [at EXCEPT ![w] = "looked"]
           \* Nothing else changes.
           /\ UNCHANGED <<aside, queue, taken>>

\* Where a writer must be to decide: at the start with the guard, after looking
\* without it.
Ready(w) == at[w] = (IF Atomic THEN "start" ELSE "looked")

\* A writer finds room and sets its bytes aside. With the guard the check and
\* the adding are this one step. Without it the check uses the remembered number.
SetAside(w) == /\ Ready(w)
               \* There is room for one more note.
               /\ Basis(w) + Size <= Limit
               \* The bytes are set aside.
               /\ aside' = aside + Size
               \* The writer may now put its note in the queue.
               /\ at' = [at EXCEPT ![w] = "aside"]
               \* Nothing else changes.
               /\ UNCHANGED <<queue, saw, taken>>

\* A writer finds no room and takes the oldest note out of the queue.
Evict(w) == /\ Ready(w)
            \* There is no room for one more note.
            /\ Basis(w) + Size > Limit
            \* Some note is in the queue; take one out.
            /\ \E old \in queue : queue' = queue \ {old}
            \* The writer still has to give that note's bytes back.
            /\ at' = [at EXCEPT ![w] = "evicted"]
            \* Nothing else changes.
            /\ UNCHANGED <<aside, saw, taken>>

\* A writer gives back the bytes of the note it took out, and starts over.
GiveBack(w) == /\ at[w] = "evicted"
               \* The bytes of one note are no longer set aside.
               /\ aside' = aside - Size
               \* The writer tries again from the start.
               /\ at' = [at EXCEPT ![w] = "start"]
               \* Nothing else changes.
               /\ UNCHANGED <<queue, saw, taken>>

\* A writer finds no room and nothing to take out: its note is dropped.
Drop(w) == /\ Ready(w)
           \* There is no room for one more note.
           /\ Basis(w) + Size > Limit
           \* The queue is empty, so nothing can make room.
           /\ queue = {}
           \* The writer is finished without adding its note.
           /\ at' = [at EXCEPT ![w] = "dropped"]
           \* Nothing else changes.
           /\ UNCHANGED <<aside, queue, saw, taken>>

\* A writer that set its bytes aside puts its note in the queue.
Enqueue(w) == /\ at[w] = "aside"
              \* The note is in the queue.
              /\ queue' = queue \cup {w}
              \* The writer is finished.
              /\ at' = [at EXCEPT ![w] = "queued"]
              \* Nothing else changes.
              /\ UNCHANGED <<aside, saw, taken>>

\* The reader takes one note out of the queue.
Take == /\ \E old \in queue : queue' = queue \ {old}
        \* It still has to give that note's bytes back.
        /\ taken' = taken + 1
        \* Nothing else changes.
        /\ UNCHANGED <<aside, at, saw>>

\* The reader gives back the bytes of a note it took out.
Return == /\ taken > 0
          \* The bytes of one note are no longer set aside.
          /\ aside' = aside - Size
          \* One fewer note waits to be given back.
          /\ taken' = taken - 1
          \* Nothing else changes.
          /\ UNCHANGED <<queue, at, saw>>

\* One step of the system: some writer does one of its steps, or the reader
\* does one of its two.
Next == \/ \E w \in Writers : \/ Look(w)
                              \/ SetAside(w)
                              \/ Evict(w)
                              \/ GiveBack(w)
                              \/ Drop(w)
                              \/ Enqueue(w)
        \/ Take
        \/ Return

\* The whole behaviour: start as in Init, then take steps (or stand still).
Spec == Init /\ [][Next]_vars

\* Promise: the bytes set aside never go over the limit.
INV_AsideWithinLimit == aside <= Limit

\* Promise: the notes in the queue never take more bytes than were set aside,
\* so the queue itself stays within the limit too.
INV_QueueWithinAside == Size * Cardinality(queue) <= aside

====
