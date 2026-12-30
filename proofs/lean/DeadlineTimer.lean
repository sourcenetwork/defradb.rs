-- The story. A caller waits for some work, but only up to a limit. Off a worker,
-- the timer that ends the wait is a job of its own on a worker, so setting one
-- costs a job. Most work is ready the first time the caller looks at it. So the
-- caller looks first, and sets the timer only when it really has to wait.
-- What must never happen: while workers run, the caller gets another answer than
-- it would have got by asking for the timer before the first look.
-- When the limit starts: when the caller begins to wait, just before its first
-- look, whoever the caller is and whenever a worker takes the timer. The caller
-- notes the time it wants the timer to fire and hands it over with the timer. So
-- the timer is due at the same time both ways, and `fired` below is what a look
-- sees of it. The new way sets the timer during the first look: when that look
-- alone outlasts the limit, the caller may see the timer only at its next look,
-- and so looks at the work once more before it gives up.
-- That the timer has a place on a worker when it is set is DeadlineRoom.tla's to
-- show: the caller holds one from before its first look.
-- Rust: crates/foundation/workers/src/pool/deadline.rs timeout_on, Place::reserve.
namespace DeadlineTimer -- Keep these names local to this proof.
-- One look at the wait: is the work ready, and has the timer fired?
structure Look where
  ready : Bool  -- The work has its answer.
  fired : Bool  -- The timer has passed the limit.
-- How a wait can end.
inductive Answer where
  | output  -- The work's own answer.
  | timedOut  -- The limit passed first.
  | noTimer  -- The timer could not be set: its workers had stopped.
  | waiting  -- Neither yet: the caller looks again later.
deriving DecidableEq -- Two answers can be compared.
-- Waiting with a timer set: at each look, the work goes before the timer.
def wait : List Look → Answer
  | [] => .waiting  -- No look left to take.
  | look :: later =>  -- Take the next look.
    if look.ready then .output else if look.fired then .timedOut else wait later
-- The old way: set the timer first, then look. `canSet` says whether workers run.
def timerFirst (canSet : Bool) (looks : List Look) : Answer :=
  if canSet then wait looks else .noTimer  -- Without a timer the wait ends at once.
-- The new way: look first, and set the timer when the work is not ready.
def lookFirst (canSet : Bool) : List Look → Answer
  | [] => .waiting  -- Nobody has looked yet, so nothing has happened.
  | look :: later =>  -- The first look.
    if look.ready then .output else timerFirst canSet (look :: later)
-- The promise: while workers run, both ways give the same answer, whatever each
-- look sees.
theorem same_answer (looks : List Look) : lookFirst true looks = timerFirst true looks := by
  cases looks with  -- Was there a look?
  | nil => rfl  -- No: both are still waiting.
  | cons look later => -- Yes: the work was ready then, or it was not.
    cases ready : look.ready <;> simp [lookFirst, timerFirst, wait, ready]
-- Work that is ready at the first look needs no timer: it answers even when none
-- could be set. This is why it costs no job.
theorem ready_needs_no_timer (canSet : Bool) (look : Look) (later : List Look)
    (ready : look.ready = true) : lookFirst canSet (look :: later) = .output := by
  simp [lookFirst, ready]  -- The first look ends it.
-- Work that is not ready still never waits without a limit: when no timer can be
-- set, the caller is told so instead of waiting for ever.
theorem no_wait_without_a_limit (look : Look) (later : List Look)
    (waits : look.ready = false) : lookFirst false (look :: later) = .noTimer := by
  simp [lookFirst, timerFirst, waits]  -- The timer is asked for, and refused.
end DeadlineTimer -- Close the local names.
