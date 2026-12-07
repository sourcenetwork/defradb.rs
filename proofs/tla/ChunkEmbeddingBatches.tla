---- MODULE ChunkEmbeddingBatches ----
\* The story: one write needs vectors for several new chunks. It asks the
\* embedding provider for them one window at a time. A window holds no more
\* texts than the provider's endpoint sends at once, so none of its batches
\* waits behind another batch of the same write. Each window gets its own
\* deadline, counted from when the window is queued. Any input of the write
\* can fail (a batch, or a sibling input such as a signature); once one has,
\* the write starts no further window.
\* Answers from completed batches stay in the request's memo. If a later
\* batch fails and the request is attempted again, the retry asks only for the
\* texts the memo does not hold.
\* What must never happen: a window that runs out of time only because the
\* write's earlier windows used it, a window started after the write has
\* already failed, or a retry asking again for a text the memo already holds.
\* What this model leaves out: another write to the same endpoint shares its
\* flights, so its batches can wait in the endpoint's queue; the deadline
\* counts from queueing, so that wait is spent from it.
\* Correspondence: crates/database/db/src/write/prepare/embedding_batches.rs
\* resolve_in_windows; crates/database/db/src/write/prepare.rs resolve_inputs
\* (try_join of the signature, embedding and other inputs);
\* crates/building-blocks/inputs/src/service.rs Service::get_many.
EXTENDS Naturals, FiniteSets

\* Switches that each turn one rule off, for the RED configurations.
\* CapWindow: a window holds at most Flights texts.
\* FreshDeadline: a window's deadline starts when it is queued.
\* StopOnFailure: a failed input stops the write from starting windows.
\* RetryNeedsMemo: the retry starts only when this attempt received an answer.
CONSTANTS CapWindow, FreshDeadline, StopOnFailure, KeepAnswers, RetryNeedsMemo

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
\* failed: some input of the current attempt has failed.
\* late: some window took longer than its deadline allowed.
\* afterFailure: some window was queued after the write had failed.
\* memo: texts whose batch answers the request memo holds.
\* everAnswered: texts any attempt of this request has answered.
\* reasked: texts asked again after the request already had their answers.
\* attempt: the first attempt, then the one retry after a failed wave.
VARIABLES waiting, window, left, elapsed, failed, late, afterFailure,
          memo, everAnswered, reasked, attempt
\* All the variables, for stuttering steps.
vars == <<waiting, window, left, elapsed, failed, late, afterFailure,
          memo, everAnswered, reasked, attempt>>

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
    /\ memo = {}
    /\ everAnswered = {}
    /\ reasked = {}
    /\ attempt = 1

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
        \* Asking a text already answered is the lost-work bug.
        /\ reasked' = reasked \cup (selected \cap everAnswered)
    \* Its deadline is a whole budget, or (rule off) what earlier windows left.
    /\ left' = IF FreshDeadline THEN Budget ELSE Budget - elapsed
    \* Remember a window queued after a failure.
    /\ afterFailure' = (afterFailure \/ failed)
    \* Time and failures do not change by queueing.
    /\ UNCHANGED <<elapsed, failed, late, everAnswered, memo, attempt>>

\* The window in flight answers, fully or with a failure after some batches.
Answer ==
    \* There is a window in flight.
    /\ window # {}
    \* A failed sibling input cancels the write before an answer arrives.
    /\ ~failed
    \* It takes one round per Flights texts; past its deadline it is late.
    /\ late' = (late \/ Rounds(window) > left)
    \* The attempt may fail before the whole window answers.
    /\ \E ok \in BOOLEAN :
        /\ failed' = (failed \/ ~ok)
        \* A batch failure keeps the batches that answered before it.
        /\ \E answered \in SUBSET window :
            \* A successful window answers every text in it.
            /\ ok => answered = window
            \* Every successful batch answer is remembered for a later retry.
            /\ everAnswered' = everAnswered \cup answered
            \* The memo keeps the answered part only when the rule is on.
            /\ memo' = IF KeepAnswers THEN memo \cup answered ELSE memo
    \* The write's clock moves on by the rounds this window took.
    /\ elapsed' = elapsed + Rounds(window)
    \* Nothing is in flight any more.
    /\ window' = {}
    /\ left' = 0
    \* The waiting chunks and the failure history stay as they were.
    /\ UNCHANGED <<waiting, afterFailure, reasked, attempt>>

\* A sibling input (a signature, another input) fails the write at any time.
SiblingFails ==
    \* It has not failed yet.
    /\ ~failed
    \* Now it has.
    /\ failed' = TRUE
    \* Nothing else changes.
    /\ UNCHANGED <<waiting, window, left, elapsed, late, afterFailure,
                   memo, everAnswered, reasked, attempt>>

\* After a failed wave, the same request runs once more from its memo.
Retry ==
    \* Only a failed first attempt with nothing in flight retries.
    /\ failed
    /\ window = {}
    /\ attempt = 1
    \* A retry needs an answer from the failed attempt; otherwise it fails.
    /\ ~RetryNeedsMemo \/ memo /= {}
    \* The retry asks only for texts the memo does not hold.
    /\ waiting' = Chunks \ memo
    \* It starts a fresh attempt with a fresh deadline history.
    /\ failed' = FALSE
    /\ late' = FALSE
    /\ elapsed' = 0
    /\ left' = 0
    /\ afterFailure' = FALSE
    /\ attempt' = 2
    /\ UNCHANGED <<window, memo, everAnswered, reasked>>

\* Each step queues a window, answers one, or fails a sibling.
Next == Queue \/ Answer \/ SiblingFails \/ Retry
\* The write may stop changing at any point.
Spec == Init /\ [][Next]_vars

\* A window never holds more texts than the endpoint sends at once.
INV_Bounded == Cardinality(window) <= Flights
\* No window takes longer than its own deadline allows.
INV_InTime == ~late
\* No window is queued once the write has failed.
INV_StopsOnFailure == ~afterFailure
\* No retry asks again for a text whose answer the memo already held.
INV_NoReaskedAnswer == reasked = {}
\* A retry never starts after an attempt that received no answer.
INV_RetryNeedsMemo == attempt = 2 => memo /= {}
====
