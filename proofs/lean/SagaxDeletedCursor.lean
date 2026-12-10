-- The story, in plain words.
--
-- A collection keeps one small marker for every document that was deleted. The
-- markers are stored sorted by the document's number, smallest first, and no
-- number has two markers.
--
-- Who acts: a reader that walks the documents of a collection in rising order
-- of their numbers, and asks for each one "is this document deleted?".
-- What can happen: to answer, the reader keeps a finger on the marker list. It
-- moves the finger forward one marker at a time, and after a few steps it gives
-- up stepping and jumps straight to the first marker that is not smaller than
-- the document it asks about.
-- What must never happen: the reader says "deleted" for a document that has no
-- marker, or "not deleted" for a document that has one. Stepping and jumping
-- must also never disagree, because the code mixes them.
--
-- crates/database/db/src/read/deleted_cursor.rs DeletedCursor::is_deleted walks
-- and answers, DeletedCursor::has_no_markers looks at the very first marker.
-- A marker whose key cannot be read as a number is skipped by the code before
-- it reaches this list, so the list here holds only readable numbers.

-- Everything here lives under one name so it cannot clash with other proofs.
namespace SagaxDeletedCursor

-- The markers are in strictly rising order: each one is smaller than every
-- marker after it.
def Rising (markers : List Nat) : Prop := List.Pairwise (fun a b => a < b) markers

-- Jumping: what is left of the list after a seek to `id`, namely every marker
-- that is not smaller than `id`.
def jump (id : Nat) (markers : List Nat) : List Nat :=
  -- Keep a marker exactly when `id` is at most that marker.
  markers.filter (fun m => decide (id ≤ m))

-- Walking the way the code does: up to `steps` single steps, then one jump.
def walk : Nat → Nat → List Nat → List Nat
  -- No single step left: jump.
  | 0, id, markers => jump id markers
  -- No marker left: nothing to move over.
  | _ + 1, _, [] => []
  -- The finger is on `first`: step over it when it is smaller than `id`,
  -- otherwise stop here with the list as it is.
  | steps + 1, id, first :: rest =>
    if first < id then walk steps id rest else first :: rest

-- The answer the reader gives: "deleted" exactly when the marker under the
-- finger is the document's own number.
def answer (id : Nat) (left : List Nat) : Bool :=
  -- Look at the first marker left, if there is one, and compare it with `id`.
  left.head? == some id

-- Helper promise: jumping to `id` in a list whose markers are all at least `id`
-- leaves the list as it is.
theorem jump_keeps_all (id : Nat) (markers : List Nat)
    (allLarge : ∀ m ∈ markers, id ≤ m) : jump id markers = markers := by
  -- Filtering keeps the whole list exactly when every element passes the test.
  unfold jump
  -- That is the library fact about filters, with our test spelled out.
  exact List.filter_eq_self.mpr (fun m inList => by simpa using allLarge m inList)

-- Promise: in a rising list, walking with any number of single steps ends on
-- the same markers as one jump. So the code may mix the two freely.
theorem walk_eq_jump (steps id : Nat) (markers : List Nat)
    (rising : Rising markers) : walk steps id markers = jump id markers := by
  -- Go through the number of single steps allowed, for every list at once.
  induction steps generalizing markers with
  -- With no single step allowed the walk is the jump, by definition.
  | zero => rfl
  -- With one more step allowed, look at the list.
  | succ steps sameForFewer =>
    cases markers with
    -- An empty list stays empty either way.
    | nil => simp [walk, jump]
    -- A list that starts with `first`.
    | cons first rest =>
      -- A rising list has a rising rest, and `first` is below all of the rest.
      have parts := List.pairwise_cons.mp rising
      -- Split on whether `first` is smaller than `id`.
      by_cases small : first < id
      -- Smaller: the walk steps over it, and the jump drops it too.
      · -- The jump drops `first` because `id` is not at most `first`.
        have dropped : jump id (first :: rest) = jump id rest := by
          simp [jump, Nat.not_le.mpr small]
        -- The walk continues on the rest, where fewer steps agree with the jump.
        simp [walk, small, dropped, sameForFewer rest parts.2]
      -- Not smaller: the walk stops, and the jump keeps the whole list.
      · -- `id` is at most `first`.
        have large : id ≤ first := Nat.le_of_not_lt small
        -- Every later marker is above `first`, so it is at least `id` as well.
        have allLarge : ∀ m ∈ first :: rest, id ≤ m := by
          -- Take any marker of the list.
          intro m inList
          -- It is `first` itself, or it is in the rest.
          cases List.mem_cons.mp inList with
          -- It is `first`: that is the fact we have.
          | inl isFirst => exact isFirst ▸ large
          -- It is later: it is above `first`, which is at least `id`.
          | inr later => exact Nat.le_of_lt (Nat.lt_of_le_of_lt large (parts.1 m later))
        -- So the jump keeps everything, exactly what the stopped walk holds.
        simp [walk, small, jump_keeps_all id (first :: rest) allLarge]

-- Promise: jumping twice lands where one jump to the later number lands. This
-- is why the finger never has to go back when the documents come in rising order.
theorem jump_jump (earlier later : Nat) (markers : List Nat)
    (ordered : earlier ≤ later) :
    jump later (jump earlier markers) = jump later markers := by
  -- Two filters in a row are one filter with both tests.
  unfold jump
  -- Rewrite the two filters as one.
  rw [List.filter_filter]
  -- The combined test and the single test agree on every marker.
  apply List.filter_congr
  -- Take any marker.
  intro m _
  -- If `later ≤ m` then `earlier ≤ m` as well, so the second test adds nothing.
  by_cases keep : later ≤ m
  -- Kept by the later test: the earlier test passes too.
  · simp [keep, Nat.le_trans ordered keep]
  -- Dropped by the later test: both sides are false.
  · simp [keep]

-- Promise: after a jump to `id` in a rising list, the marker under the finger
-- is `id` exactly when `id` has a marker. This is the right answer.
theorem jump_answers (id : Nat) (markers : List Nat) (rising : Rising markers) :
    (jump id markers).head? = some id ↔ id ∈ markers := by
  -- Go through the list from its start.
  induction markers with
  -- No markers: nothing under the finger, and `id` has no marker.
  | nil => simp [jump]
  -- A list that starts with `first`.
  | cons first rest sameForRest =>
    -- A rising list has a rising rest, and `first` is below all of the rest.
    have parts := List.pairwise_cons.mp rising
    -- Split on whether the jump keeps `first`.
    by_cases keep : id ≤ first
    -- Kept: `first` is under the finger.
    · -- The jump starts with `first`.
      have kept : jump id (first :: rest) = first :: jump id rest := by
        simp [jump, keep]
      -- Rewrite with that, and prove both directions.
      rw [kept]
      constructor
      -- If `first` is `id`, then `id` is in the list.
      · intro same
        -- The marker under the finger is `first`, so `first = id`.
        have : first = id := by simpa using same
        -- So `id` is the first element.
        exact this ▸ List.mem_cons_self first rest
      -- If `id` is in the list, it must be `first`.
      · intro inList
        cases List.mem_cons.mp inList with
        -- It is `first`: the finger is on it.
        | inl isFirst => simp [isFirst]
        -- It is later: then it is above `first`, but it is also at most `first`.
        | inr later => exact absurd (parts.1 id later) (Nat.not_lt.mpr keep)
    -- Dropped: the answer comes from the rest of the list.
    · -- The jump skips `first`.
      have dropped : jump id (first :: rest) = jump id rest := by
        simp [jump, keep]
      -- Rewrite with that and with the answer for the rest.
      rw [dropped, sameForRest parts.2]
      constructor
      -- A marker in the rest is a marker in the whole list.
      · exact fun later => List.mem_cons_of_mem first later
      -- A marker in the whole list is in the rest, because it is not `first`.
      · intro inList
        cases List.mem_cons.mp inList with
        -- It cannot be `first`: `first` is smaller than `id`.
        | inl isFirst => exact absurd (isFirst ▸ Nat.le_refl id) keep
        -- It is in the rest: done.
        | inr later => exact later

-- Promise: the reader's answer is right. Starting from the markers left after
-- an earlier document, walking to a later document and looking under the finger
-- says "deleted" exactly when that document has a marker.
theorem walk_answers (steps earlier later : Nat) (markers : List Nat)
    (rising : Rising markers) (ordered : earlier ≤ later) :
    answer later (walk steps later (jump earlier markers)) = true ↔ later ∈ markers := by
  -- What is left after the earlier document is still a rising list.
  have stillRising : Rising (jump earlier markers) := by
    -- A filter of a rising list is rising.
    exact List.Pairwise.filter _ rising
  -- Walking equals jumping, and two jumps equal the later jump.
  rw [walk_eq_jump steps later _ stillRising, jump_jump earlier later markers ordered]
  -- The answer compares the marker under the finger with the document's number.
  unfold answer
  -- That comparison is true exactly when they are equal, which is the promise above.
  simpa using jump_answers later markers rising

-- Promise: when the very first look finds no marker at all, no document is
-- deleted, so a reader may skip the question for every document.
theorem none_first_means_none_deleted (markers : List Nat)
    (empty : markers.head? = none) (id : Nat) : id ∉ markers := by
  -- A list with nothing at its start is the empty list.
  have isEmpty : markers = [] := List.head?_eq_none_iff.mp empty
  -- Nothing is in the empty list.
  simp [isEmpty]

-- End of the shared name.
end SagaxDeletedCursor
