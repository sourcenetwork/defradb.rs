/-!
# ChunkFillGate: when a node fills in another node's missing vector

The story, in plain words. A node that holds a chunk without a vector may ask
its own embedding model for one and write it back, so that a chunk whose
writer never embedded it still gets a vector. Its sweep looks at every chunk
it holds and decides, for each, one of three things: skip it (the node does
not fill in at all, the chunk is gone, or it already has a vector), ask its
model now, or note it and ask at a later sweep. It may only ask for a chunk it
did not write or keep, whose text it can read, and that has waited a whole
sweep, so the writer - whose owed record exists and whose model the schema
names - had its turn at the chunk first. The write-back then re-reads the chunk
in one transaction and writes a vector only if one is still missing.

What must never happen:

1. a node asks for a chunk before it waited a whole sweep (`ask_waited`,
   `no_ask_after_one_sweep`), which is the writer's turn being taken away;
2. a node asks for a chunk its own owed log names (`ask_is_others`), asks at
   all when it was started without fill-in (`ask_is_opted_in`), or asks for a
   chunk whose text it cannot read (`ask_is_readable`);
3. a write lands over a vector that arrived during the wait, or onto a chunk
   that went (`write_is_bare`, `write_is_live`).

Code it models:
`crates/database/db/src/chunk/embed/update.rs` `build`, `Built::Nothing` (the
write-back that finds a vector already there), and the gates a new sweep must
apply, which this module is the contract for: a page of chunks, a verdict per
chunk (`skip`, `wait`, `answer`), a candidate that waited a whole sweep, and the
node's fill-in setting.
-/

namespace ChunkFillGate -- Keep the fill's gates separate from other models.

-- What a sweep does with one chunk it holds.
inductive Verdict where -- The only three things a sweep may decide.
  | skip -- Leave the chunk alone.
  | wait -- Note it; a later sweep may ask for it.
  | ask -- Ask this node's model for a vector now.
  deriving DecidableEq, Repr

-- The guards, in the order the sweep applies them: whether the node was
-- started with fill-in, whether the chunk is live, whether it already holds a
-- vector, whether this node's own owed log names it, whether its text cannot
-- be read, and whether it has waited a whole sweep.
def verdict (optedIn live vectored owed sealed waited : Bool) : Verdict :=
  if !optedIn then .skip -- a node without fill-in fills in nothing;
  else if !live then .skip -- a chunk that went is nothing to fill;
  else if vectored then .skip -- the vector arrived, so nothing is missing;
  else if owed then .skip -- the node owes it already, and asks in its own name;
  else if sealed then .skip -- it cannot read the text, so it cannot embed it;
  else if waited then .ask -- it waited, so the writer had its turn;
  else .wait -- seen at this sweep; ask no sooner than the next one.

-- Law 1: a sweep asks only for a chunk that waited a whole sweep.
theorem ask_waited (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : waited = true := by
  -- Split every guard; only the last one lets a sweep ask.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- Law 1, as a chunk is met: a chunk first seen at this sweep is not asked for.
theorem no_ask_after_one_sweep (optedIn live vectored owed sealed : Bool) :
    verdict optedIn live vectored owed sealed false ≠ .ask := by
  intro h -- suppose it asked a chunk that did not wait;
  have hw := ask_waited _ _ _ _ _ _ h -- the wait would have to hold;
  cases hw -- and it does not.

-- Law 2: a sweep asks only for a chunk this node's own owed log does not name.
theorem ask_is_others (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : owed = false := by
  -- Split up to the owed guard: an owed chunk is skipped before the wait.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- Law 2, in the shape the model checks: an unopted node asks for nothing.
theorem ask_is_opted_in (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : optedIn = true := by
  -- Split the first guard: an unopted node skips before it ever asks.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- Law 2: a sweep asks only for a chunk whose text it can read.
theorem ask_is_readable (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : sealed = false := by
  -- Split up to the sealed guard: it is checked before the wait.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- A sweep asks only for a live chunk.
theorem ask_is_live (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : live = true := by
  -- Split the first two guards: a chunk that went is skipped before the wait.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- A sweep asks only for a chunk with no vector yet.
theorem ask_has_no_vector (optedIn live vectored owed sealed waited : Bool)
    (h : verdict optedIn live vectored owed sealed waited = .ask) : vectored = false := by
  -- Split up to the vector guard: a chunk that has one is skipped.
  by_cases hopt : optedIn <;> by_cases hlive : live <;> by_cases hvec : vectored
    <;> by_cases howed : owed <;> by_cases hsealed : sealed <;> by_cases hwaited : waited
    <;> simp_all [verdict]

-- What the write-back does: write the vector, or leave the chunk alone.
inductive Action where -- The two outcomes of the fill's transaction.
  | write -- Store the vector the model gave.
  | nothing -- Leave the chunk as the transaction found it.
  deriving DecidableEq, Repr

-- The write-back re-reads the chunk and writes only a vector still missing:
-- its guard is the chunk being live and bare.
def apply (live vectored : Bool) : Action :=
  if live && !vectored then .write -- the vector is still missing;
  else .nothing -- the chunk went, or a vector arrived during the wait.

-- Law 3: a fill never writes over a vector that arrived during its wait.
theorem write_is_bare (live vectored : Bool) (h : apply live vectored = .write) :
    vectored = false := by
  -- Split the write's two guards: a vector that is there is left alone.
  by_cases hlive : live <;> by_cases hvec : vectored <;> simp_all [apply]

-- Law 3: a fill never writes onto a chunk that went while the model answered.
theorem write_is_live (live vectored : Bool) (h : apply live vectored = .write) :
    live = true := by
  -- Split the write's two guards: a chunk that went is left alone.
  by_cases hlive : live <;> by_cases hvec : vectored <;> simp_all [apply]

-- The wait decided by its own sweeps: what a sweep leaves behind for a chunk.
inductive Wait where -- How long a bare chunk has waited, as a sweep sees it.
  | unseen -- no sweep has noticed it yet;
  | seen -- one sweep noticed it, and it may not be asked for yet;
  | waited -- it was noticed at an earlier sweep, so the writer had its turn.
  deriving DecidableEq, Repr

-- The bookkeeping `Sweep::run` keeps: a chunk with a vector, or that went,
-- drops out; a bare chunk moves one step toward being asked for.
def look (bare : Bool) (before : Wait) : Wait :=
  if !bare then .unseen -- a vector, or a chunk that went, is no candidate;
  else match before with
    | .unseen => .seen -- noticed for the first time;
    | .seen => .waited -- noticed once before: the wait is over;
    | .waited => .waited -- it stays a candidate until it is answered.

-- One look at a bare chunk is not enough to ask for it.
theorem one_look_waits : look true .unseen = .seen := by
  rfl -- the first sweep only notices the chunk.

-- Two looks at a bare chunk are enough, so the writer's turn comes first.
theorem two_looks_are_enough : look true (look true .unseen) = .waited := by
  rfl -- the second sweep finds the chunk waited a whole sweep.

-- A vector that arrives clears the wait, so no sweep asks for the chunk.
theorem a_vector_clears_the_wait (before : Wait) : look false before = .unseen := by
  rfl -- the bare test comes before the wait bookkeeping.

-- A chunk already waited stays waited while it is still bare.
theorem waited_stays_waited : look true .waited = .waited := by
  rfl -- the wait is over and nothing answered it yet.

-- Law 1, from the bookkeeping itself: a chunk one sweep noticed is not asked
-- for by that sweep, whichever guards the node runs with.
theorem first_sweep_never_asks (optedIn live vectored owed sealed : Bool) :
    verdict optedIn live vectored owed sealed (look true .unseen == .waited)
      = verdict optedIn live vectored owed sealed false := by
  rfl -- one look yields seen, which is not waited.

-- Law 1, in the model's own words: a chunk seen once and then stayed bare is
-- asked for by the next sweep that finds it still bare.
theorem a_bare_chunk_is_asked_at_the_second_sweep :
    verdict true true false false false (look true (look true .unseen) == .waited) = .ask := by
  rfl -- opted in, live, bare, not owed, readable, and waited.

end ChunkFillGate -- End the fill gate contract.
