-- The story, in plain words.
--
-- A database has one sagax engine for all its collections. Inside the engine every
-- collection needs a number of its own. The number is taken from a hash of the
-- collection's version, so the same collection gets the same number after a restart
-- and the compiled queries kept on disk still fit.
--
-- Two versions can hash to the same number. Then the newer one takes the next number
-- that nobody holds. What must never happen: two collections share one number, because
-- the engine would then decode one collection's documents with the other's fields.
--
-- crates/engine/query/src/sagax_bridge/binding.rs Bindings::with_all assigns the numbers.
namespace SagaxCatalogBinding

-- Walk upward from `start` and return the first number that is not taken.
-- `fuel` is how many numbers we are willing to try; it runs out only when all are taken.
def probe (taken : Nat → Bool) : Nat → Nat → Option Nat
  -- No tries left: give up.
  | _, 0 => none
  -- One more try: keep `start` when it is free, otherwise look at the next number.
  | start, fuel + 1 => if taken start then probe taken (start + 1) fuel else some start

-- Promise: a number the walk returns is never one that is already taken.
theorem probe_returns_free (taken : Nat → Bool) (fuel start id : Nat)
    (h : probe taken start fuel = some id) : taken id = false := by
  -- We reason on how many tries are left, for every starting number at once.
  induction fuel generalizing start with
  -- With no tries left the walk returns nothing, so it cannot have returned `id`.
  | zero => simp [probe] at h
  | succ n ih =>
    -- Open one step of the walk.
    simp only [probe] at h
    -- Either the starting number is taken or it is free.
    by_cases ht : taken start = true
    -- Taken: the walk moved on, and the shorter walk already keeps the promise.
    · simp [ht] at h
      exact ih (start + 1) h
    -- Free: the walk returned the starting number itself, which we just saw is free.
    · simp [ht] at h
      subst h
      simpa using ht

-- Promise: a free starting number is returned as it is, so a collection whose hash
-- collides with nobody keeps the number its hash gives, whatever was registered before.
theorem probe_keeps_free_start (taken : Nat → Bool) (fuel start : Nat)
    (h : taken start = false) : probe taken start (fuel + 1) = some start := by
  -- One step of the walk sees a free number and stops there.
  simp [probe, h]

-- Promise: a new collection never receives the number of a collection registered before
-- it, so no two collections ever share one number.
theorem new_number_differs_from_every_taken (taken : Nat → Bool) (fuel start id other : Nat)
    (h : probe taken start fuel = some id) (hOther : taken other = true) : id ≠ other := by
  -- Suppose the two numbers were equal.
  intro hEq
  -- Then the returned number would be taken, which the first promise rules out.
  have hFree := probe_returns_free taken fuel start id h
  rw [hEq, hOther] at hFree
  -- "true = false" is impossible.
  exact Bool.noConfusion hFree

end SagaxCatalogBinding
