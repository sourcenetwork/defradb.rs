---- MODULE ChunkEmbeddingBatches ----
\* The story: one write needs vectors for several new chunks. It asks the
\* embedding provider for them one window at a time. A window holds no more
\* texts than the provider's endpoint sends at once, so none of its batches
\* waits behind another batch of the same write. Each window gets its own
\* deadline, counted from when the window is queued. Any input of the write
\* can fail (a batch, or a sibling input such as a signature); once one has,
\* the write starts no further window.
\* What must never happen: a window that runs out of time only because the
\* write's earlier windows used it, or a window started after the write has
\* already failed.
\* What this model leaves out: another write to the same endpoint shares its
\* flights, so its batches can wait in the endpoint's queue; the deadline
\* counts from queueing, so that wait is spent from it.
\* Correspondence: crates/database/db/src/write/prepare/embedding_batches.rs
\* resolve_in_windows; crates/database/db/src/write/prepare.rs resolve_inputs
\* (try_join of the signature, embedding, relationship-operation and other
\* inputs; only the embedding windows are this model's);
\* crates/building-blocks/inputs/src/service.rs Service::get_many.
EXTENDS Naturals, FiniteSets

\* Switches that each turn one rule off, for the RED configurations.
\* CapWindow: a window holds at most Flights texts.
\* FreshDeadline: a window's deadline starts when it is queued.
\* StopOnFailure: a failed input stops the write from starting windows.
CONSTANTS CapWindow, FreshDeadline, StopOnFailure

\* Three chunks need two windows when a window holds two.
Chunks == 1..3
\* The endpoint sends this many texts at once (one per flight here).
Flights == 2
\* A deadline covers one round of flights.
Budget == 1

\* waiting: chunks not asked for yet.
\* window: the chunks of the window in flight, or {} between windows.
\* left: the time the window in flight may still take.
\* elapsed: the time the write's earlier windows took.
\* failed: some input of the write has failed.
\* late: some window took longer than its deadline allowed.
\* afterFailure: some window was queued after the write had failed.
VARIABLES waiting, window, left, elapsed, failed, late, afterFailure
\* All the variables, for stuttering steps.
vars == <<waiting, window, left, elapsed, failed, late, afterFailure>>

\* Rounds of flights a window takes: every Flights texts need one round.
Rounds(set) == (Cardinality(set) + Flights - 1) \div Flights

\* At first every chunk is waiting, nothing is in flight and nothing failed.
Init ==
    /\ waiting = Chunks
    /\ window = {}
    /\ left = 0
    /\ elapsed = 0
    /\ failed = FALSE
    /\ late = FALSE
    /\ afterFailure = FALSE

\* The write queues its next window: one service call.
Queue ==
    \* Only one window at a time, and only while chunks wait.
    /\ window = {}
    \* A failed write starts nothing more (unless the rule is off).
    /\ ~(StopOnFailure /\ failed)
    /\ \E selected \in SUBSET waiting:
        \* The window is some nonempty set of waiting chunks...
        /\ selected # {}
        \* ...of at most Flights texts.
        /\ ~CapWindow \/ Cardinality(selected) <= Flights
        \* It goes in flight and stops waiting.
        /\ window' = selected
        /\ waiting' = waiting \ selected
    \* Its deadline is a whole budget, or (rule off) what earlier windows left.
    /\ left' = IF FreshDeadline THEN Budget ELSE Budget - elapsed
    \* Remember a window queued after a failure.
    /\ afterFailure' = (afterFailure \/ failed)
    \* Time and failures do not change by queueing.
    /\ UNCHANGED <<elapsed, failed, late>>

\* The window in flight answers, fully or with a failure.
Answer ==
    \* There is a window in flight.
    /\ window # {}
    \* It takes one round per Flights texts; past its deadline it is late.
    /\ late' = (late \/ Rounds(window) > left)
    \* Some answer may fail, which fails the write.
    /\ \E ok \in BOOLEAN : failed' = (failed \/ ~ok)
    \* The write's clock moves on by the rounds this window took.
    /\ elapsed' = elapsed + Rounds(window)
    \* Nothing is in flight any more.
    /\ window' = {}
    /\ left' = 0
    \* The waiting chunks and the failure history stay as they were.
    /\ UNCHANGED <<waiting, afterFailure>>

\* A sibling input (a signature, another input) fails the write at any time.
SiblingFails ==
    \* It has not failed yet.
    /\ ~failed
    \* Now it has.
    /\ failed' = TRUE
    \* Nothing else changes.
    /\ UNCHANGED <<waiting, window, left, elapsed, late, afterFailure>>

\* Each step queues a window, answers one, or fails a sibling.
Next == Queue \/ Answer \/ SiblingFails
\* The write may stop changing at any point.
Spec == Init /\ [][Next]_vars

\* A window never holds more texts than the endpoint sends at once.
INV_Bounded == Cardinality(window) <= Flights
\* No window takes longer than its own deadline allows.
INV_InTime == ~late
\* No window is queued once the write has failed.
INV_StopsOnFailure == ~afterFailure
====
