---- MODULE ByteBoundedCache ----
\* The story, in plain words.
\*
\* A node keeps answers it may need again in a cache. The answers differ in
\* size, so the cache has a budget in bytes, and it keeps one running number:
\* the bytes it holds. It also keeps a list of what it stored, oldest first.
\*
\* Who acts: writers, which each store one answer under a key, and one
\* invalidator, which says "everything fetched before now is out of date" and
\* then empties the cache. They run at the same time on different threads.
\*
\* What can happen: two writers arrive together while the cache is nearly full.
\* A writer that finds no room throws the oldest answer away to make room. Two
\* writers store under the same key, so the second replaces the first. The
\* invalidator runs while a writer is in the middle of storing.
\*
\* What must never happen:
\*   - the bytes held go over the budget;
\*   - the cache holds more bytes of answers than the running number says;
\*   - bytes stay counted for answers that are gone, once everyone is done;
\*   - an old line of the list throws away the answer that replaced its own;
\*   - an answer fetched before the invalidator spoke is still in the cache
\*     after the invalidator finished.
\*
\* The guards:
\*   - Atomic: a writer checks for room and takes its bytes in ONE step;
\*   - CheckId: a line of the list removes only the very answer it was written
\*     for, never a later answer under the same key;
\*   - Recheck: a writer looks at the invalidator's counter again after it
\*     stored, and takes its answer back out if the counter moved.
\*
\* crates/building-blocks/inputs/src/cache.rs: Cache::insert is the writer,
\* Cache::reserve is its search for room, Cache::remove_entry is the removal by
\* a line of the list, and Cache::invalidate is the invalidator.

\* Numbers, the size of a set and lists are needed below.
EXTENDS Naturals, FiniteSets, Sequences

\* Writers: the writers. Shared: the writers that all store under one common
\* key (every other writer has a key of its own). Size: the bytes of one answer.
\* Budget: the byte budget. Atomic, CheckId, Recheck: TRUE keeps that guard,
\* FALSE removes it. Invalidates: whether the invalidator acts at all.
CONSTANTS Writers, Shared, Size, Budget, Atomic, CheckId, Recheck, Invalidates

\* held: the running number, the bytes held. map: the answers in the cache now,
\* each written as (key, writer). order: the list of what was stored, oldest
\* first. gen: the invalidator's counter. at: where each writer is in its work.
\* saw: the running number a writer last looked at (used only without the
\* Atomic guard). noted: the counter a writer read when its fetch began.
\* inv: where the invalidator is. owed: answers the invalidator removed and has
\* not yet given the bytes back for. wronged: whether a line of the list ever
\* removed an answer other than its own.
VARIABLES held, map, order, gen, at, saw, noted, inv, owed, wronged

\* All the variables together, for the "nothing else changes" shorthand.
vars == <<held, map, order, gen, at, saw, noted, inv, owed, wronged>>

\* The key a writer stores under: the common key, or a key of its own.
Key(w) == IF w \in Shared THEN "common" ELSE w

\* The answer a writer stores: its key and itself, so two answers under one key
\* can still be told apart.
Entry(w) == <<Key(w), w>>

\* The answers in the cache under key k: none or one.
Under(k) == {e \in map : e[1] = k}

\* At the start nothing is held, the cache and the list are empty, the counter
\* is 0, every writer is idle, and the invalidator has done nothing.
Init == /\ held = 0
        /\ map = {}
        /\ order = <<>>
        /\ gen = 0
        /\ at = [w \in Writers |-> "idle"]
        /\ saw = [w \in Writers |-> 0]
        /\ noted = [w \in Writers |-> 0]
        /\ inv = "idle"
        /\ owed = 0
        /\ wronged = FALSE

\* A writer's fetch begins: it reads the invalidator's counter and keeps it.
Note(w) == /\ at[w] = "idle"
           \* It remembers the counter it sees.
           /\ noted' = [noted EXCEPT ![w] = gen]
           \* It now has an answer to store.
           /\ at' = [at EXCEPT ![w] = "start"]
           \* Nothing else changes.
           /\ UNCHANGED <<held, map, order, gen, saw, inv, owed, wronged>>

\* A writer about to store looks at the counter once: if the invalidator spoke
\* since the fetch began, the answer is out of date and is not stored.
Check(w) == /\ at[w] = "start"
            \* Same counter: go and find room. Moved counter: give up.
            /\ at' = [at EXCEPT ![w] = IF gen = noted[w] THEN "seeking" ELSE "refused"]
            \* Nothing else changes.
            /\ UNCHANGED <<held, map, order, gen, saw, noted, inv, owed, wronged>>

\* Without the Atomic guard only: a writer looks at the running number and
\* remembers it, to decide on it later.
Look(w) == /\ ~Atomic
           \* The writer is looking for room.
           /\ at[w] = "seeking"
           \* It remembers the number it sees.
           /\ saw' = [saw EXCEPT ![w] = held]
           \* It has now looked.
           /\ at' = [at EXCEPT ![w] = "looked"]
           \* Nothing else changes.
           /\ UNCHANGED <<held, map, order, gen, noted, inv, owed, wronged>>

\* Where a writer must be to decide about room: looking for it with the guard,
\* after its look without the guard.
Ready(w) == at[w] = (IF Atomic THEN "seeking" ELSE "looked")

\* The number a writer decides on: the live running number with the guard, the
\* number it looked at earlier without it.
Basis(w) == IF Atomic THEN held ELSE saw[w]

\* A writer finds room and takes its bytes. With the guard the check and the
\* adding are this one step.
Take(w) == /\ Ready(w)
           \* There is room for one more answer.
           /\ Basis(w) + Size <= Budget
           \* The bytes are now held.
           /\ held' = held + Size
           \* The writer may now store its answer.
           /\ at' = [at EXCEPT ![w] = "taken"]
           \* Nothing else changes.
           /\ UNCHANGED <<map, order, gen, saw, noted, inv, owed, wronged>>

\* A writer finds no room and uses the oldest line of the list to remove an
\* answer. With the CheckId guard the line removes only the very answer it was
\* written for; without it the line removes whatever is under its key.
Evict(w) == /\ Ready(w)
            \* There is no room for one more answer.
            /\ Basis(w) + Size > Budget
            \* The list has a line to use.
            /\ order # <<>>
            \* line: the oldest line. gone: what that line removes.
            /\ LET line == Head(order)
                   gone == IF CheckId THEN map \cap {line} ELSE Under(line[1])
               IN  \* The line is used up.
                   /\ order' = Tail(order)
                   \* What it removes leaves the cache.
                   /\ map' = map \ gone
                   \* Removing an answer other than the line's own is the wrong.
                   /\ wronged' = (wronged \/ (gone # {} /\ gone # {line}))
                   \* Something was removed: its bytes must be given back.
                   \* Nothing was removed: look for room again.
                   /\ at' = [at EXCEPT ![w] = IF gone = {} THEN "seeking" ELSE "evicted"]
            \* Nothing else changes.
            /\ UNCHANGED <<held, gen, saw, noted, inv, owed>>

\* A writer finds no room and no line to use: its answer is not stored.
Full(w) == /\ Ready(w)
           \* There is no room for one more answer.
           /\ Basis(w) + Size > Budget
           \* The list is empty, so nothing can make room.
           /\ order = <<>>
           \* The writer is finished without storing.
           /\ at' = [at EXCEPT ![w] = "refused"]
           \* Nothing else changes.
           /\ UNCHANGED <<held, map, order, gen, saw, noted, inv, owed, wronged>>

\* A writer that took its bytes stores its answer. An answer already under the
\* same key is replaced, and the writer then owes that answer's bytes back.
Put(w) == /\ at[w] = "taken"
          \* The old answer under the key, if any, leaves; the new one enters.
          /\ map' = (map \ Under(Key(w))) \cup {Entry(w)}
          \* Replaced something: give its bytes back next. Otherwise go on.
          /\ at' = [at EXCEPT ![w] = IF Under(Key(w)) = {} THEN "put" ELSE "replaced"]
          \* Nothing else changes.
          /\ UNCHANGED <<held, order, gen, saw, noted, inv, owed, wronged>>

\* A writer writes its line at the end of the list.
Push(w) == /\ at[w] = "put"
           \* The line names the very answer it was written for.
           /\ order' = Append(order, Entry(w))
           \* The writer has one thing left to do.
           /\ at' = [at EXCEPT ![w] = "pushed"]
           \* Nothing else changes.
           /\ UNCHANGED <<held, map, gen, saw, noted, inv, owed, wronged>>

\* Whether a writer must take its answer back out: with the Recheck guard, when
\* the invalidator's counter moved since the writer's fetch began.
Stale(w) == Recheck /\ gen # noted[w]

\* A writer finishes. With the Recheck guard it looks at the counter again and
\* takes its answer back out when the counter moved.
Settle(w) == /\ at[w] = "pushed"
             \* An out-of-date answer leaves the cache; any other stays.
             /\ map' = IF Stale(w) THEN map \ {Entry(w)} ELSE map
             \* Took its own answer out: give the bytes back next. Out of date
             \* but already removed by someone else: finished, not stored.
             \* Otherwise: finished, stored.
             /\ at' = [at EXCEPT ![w] = IF Stale(w)
                                        THEN (IF Entry(w) \in map THEN "undone" ELSE "refused")
                                        ELSE "stored"]
             \* Nothing else changes.
             /\ UNCHANGED <<held, order, gen, saw, noted, inv, owed, wronged>>

\* A writer gives back the bytes of an answer it removed: one it threw away to
\* make room, one it replaced, or its own out-of-date one.
Return(w) == /\ at[w] \in {"evicted", "replaced", "undone"}
             \* The bytes of one answer are no longer held.
             /\ held' = held - Size
             \* After throwing away: look for room again. After replacing: go
             \* on to write the line. After taking its own out: finished.
             /\ at' = [at EXCEPT ![w] = CASE at[w] = "evicted" -> "seeking"
                                          [] at[w] = "replaced" -> "put"
                                          [] at[w] = "undone" -> "refused"]
             \* Nothing else changes.
             /\ UNCHANGED <<map, order, gen, saw, noted, inv, owed, wronged>>

\* The invalidator speaks: it moves its counter BEFORE it removes anything.
Bump == /\ Invalidates
        \* It has not spoken yet.
        /\ inv = "idle"
        \* The counter moves.
        /\ gen' = gen + 1
        \* Next it empties the cache.
        /\ inv' = "bumped"
        \* Nothing else changes.
        /\ UNCHANGED <<held, map, order, at, saw, noted, owed, wronged>>

\* The invalidator empties the cache.
Sweep == /\ inv = "bumped"
         \* Every answer in the cache now leaves it.
         /\ map' = {}
         \* It owes back the bytes of each answer it removed.
         /\ owed' = owed + Cardinality(map)
         \* The invalidator is finished.
         /\ inv' = "done"
         \* Nothing else changes.
         /\ UNCHANGED <<held, order, gen, at, saw, noted, wronged>>

\* The invalidator gives back the bytes of one answer it removed.
Repay == /\ owed > 0
         \* The bytes of one answer are no longer held.
         /\ held' = held - Size
         \* One fewer answer waits to be given back.
         /\ owed' = owed - 1
         \* Nothing else changes.
         /\ UNCHANGED <<map, order, gen, at, saw, noted, inv, wronged>>

\* One step of the system: some writer does one of its steps, or the
\* invalidator does one of its three.
Next == \/ \E w \in Writers : \/ Note(w)
                              \/ Check(w)
                              \/ Look(w)
                              \/ Take(w)
                              \/ Evict(w)
                              \/ Full(w)
                              \/ Put(w)
                              \/ Push(w)
                              \/ Settle(w)
                              \/ Return(w)
        \/ Bump
        \/ Sweep
        \/ Repay

\* The whole behaviour: start as in Init, then take steps (or stand still).
Spec == Init /\ [][Next]_vars

\* Whether every writer is finished and the invalidator owes nothing.
Quiet == /\ \A w \in Writers : at[w] \in {"stored", "refused"}
         /\ owed = 0

\* Promise: the bytes held never go over the budget.
INV_WithinBudget == held <= Budget

\* Promise: the answers in the cache never take more bytes than the running
\* number says, so the cache itself stays within the budget too.
INV_LiveWithinHeld == Size * Cardinality(map) <= held

\* Promise: once everyone is finished, the running number is exactly the bytes
\* of the answers still in the cache, so nothing is counted for answers that
\* are gone.
INV_NothingLeaks == Quiet => held = Size * Cardinality(map)

\* Promise: a key never has two answers at once.
INV_OnePerKey == \A a, b \in map : a[1] = b[1] => a = b

\* Promise: a line of the list never removes an answer other than its own.
INV_EvictsItsOwn == ~wronged

\* Promise: once the invalidator is finished, no writer has finished storing an
\* answer that was fetched before the invalidator spoke.
INV_NoStaleKept == inv = "done" =>
                     \A w \in Writers :
                       (at[w] = "stored" /\ Entry(w) \in map) => noted[w] = gen

====
