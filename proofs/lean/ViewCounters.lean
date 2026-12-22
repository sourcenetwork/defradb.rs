import DefraConvergence.LocalState
import DefraConvergence.CrdtField
import OperandFold

/-!
# The split count and the entry count: blind counter merges that stay exact

The story. A node keeps two numbers per view generation without scanning
for them: the split count (how many of the view's groups have competing
heads) and the entry count (how many position keys the generation holds,
the reserved empty-group entries included). Both are updated in the same
transaction as the head change, by the serving-the-winner step, as a blind
merge of a signed 64-bit counter operand: never read, so never conflicting.
regolith stores the operands and folds them later, in whatever grouping it
likes (`full_merge` over a run, `partial_merge` of two neighbours).

Who acts: every transaction that changes a group's heads, each adding one
operand; regolith, folding operands at read and compaction time. What can
happen: operands are folded in any grouping, and transactions that do not
conflict commit in any order. What must never happen: the folded value
differs from the true number of split groups or of position keys.

We prove two halves.

* **The operator contract** (regolith's `MergeOperator`, checked in Rust by
  `check_merge_operator`): `full_merge` is the fold of its operands onto the
  base (`fullMerge_folds`); `partial_merge` is exact, so folding two
  neighbours first gives the same value (`partial_exact`), and it is
  associative (`partial_assoc`); the order of operands does not matter
  (`fold_perm`); a zero operand changes nothing (`zero_identity`). These come
  from the wrapping 64-bit addition the existing `i64` counter operand uses,
  reusing `DefraConvergence.word64Add`, the commutative merge core
  (`DefraConvergence.CrdtField`), and the binary-counter fold
  (`OperandFold.counterFold_eq_leftFold`).
* **The deltas keep the count exact.** A step's operand is +1 for a key that
  did not exist and is put, −1 for a key that existed and is deleted, 0
  otherwise (`step_exact`). Over any run of steps, the base plus every operand
  is the final number of keys (`run_exact`). The split count is the same
  shape, with one key per split group (`split_delta`). A delta that counts a
  delete of a key that is not there drifts (`blind_delete_drifts`), so the
  step must count only the positions it actually removes.

The Rust this models. Existing: the `i64` counter operand and its folds in
`crates/engine/storage/src/backends/regolith/merge/mod.rs` (`counter_i64`,
`add_legacy`, `DefraMergeOperator::partial_merge`,
`DefraMergeOperator::full_merge`). The `h/vn/` entry count
(`crates/engine/storage/src/keys/view/entry_count.rs` `ViewEntryCountKey`),
moved by the serving-the-winner step,
`crates/database/views/src/single/winner.rs` `serve_winner`, by one operand of
the keys it puts less the keys it deletes. Planned (#3647, "Local group
state"): the `h/vs/` split count.
-/

namespace ViewCounters

open DefraConvergence

/-! ## The operator contract -/

/-- A counter operand or value: an `i64` read as its 64-bit pattern, so a
    negative delta is a large number below `2^64`, and adding is wrapping. -/
abbrev Word := Word64

/-- Folding operands onto a starting value, left to right, by wrapping addition. -/
def fold (start : Word) (ops : List Word) : Word := ops.foldl word64Add start

/-- regolith's `full_merge`: with no operands, the base as it is; otherwise the
    operands folded onto the base, or onto zero when there is no base. -/
def fullMerge (base : Option Word) (ops : List Word) : Option Word :=
  -- No operands: nothing to fold.
  if ops = [] then base
  -- Some operands: fold them onto the base, or zero.
  else some (fold (base.getD 0) ops)

/-- regolith's `partial_merge`: two neighbouring operands fold into one, always. -/
def partialMerge (a b : Word) : Option Word := some (word64Add a b)

/-- **`full_merge` folds.** With at least one operand, the result is the left
    fold of the operands onto the base. -/
theorem fullMerge_folds (base : Option Word) (ops : List Word) (h : ops ≠ []) :
    fullMerge base ops = some (fold (base.getD 0) ops) := by
  -- The non-empty branch.
  simp [fullMerge, h]

/-- **`partial_merge` is exact.** Anywhere in a run, replacing two neighbouring
    operands with their partial merge gives the same folded value. -/
theorem partial_exact (start : Word) (pre post : List Word) (a b : Word) :
    fold start (pre ++ a :: b :: post) = fold start (pre ++ word64Add a b :: post) := by
  -- Fold through `pre`, then the two operands, then `post`.
  simp only [fold, List.foldl_append, List.foldl_cons]
  -- Adding `a` then `b` equals adding `a + b`: associativity.
  rw [word64Add_assoc]

/-- **`partial_merge` is associative.** Folding three operands pairwise in
    either grouping gives the same operand. -/
theorem partial_assoc (a b c : Word) :
    word64Add (word64Add a b) c = word64Add a (word64Add b c) :=
  -- Wrapping addition is associative.
  word64Add_assoc a b c

/-- The counter merge as the commutative, associative merge every CRDT field
    of `DefraConvergence.CrdtField` instantiates. -/
def counterMerge : CrdtField.CommMerge Word where
  -- Merge two values by wrapping addition.
  merge := word64Add
  -- The order of the two does not matter.
  comm := word64Add_comm
  -- Nor does the grouping.
  assoc := word64Add_assoc

/-- **Order does not matter.** Two runs holding the same operands, in any
    order, fold to the same value: transactions that commit in any order give
    the same count. -/
theorem fold_perm {l₁ l₂ : List Word} (p : l₁.Perm l₂) :
    ∀ start, fold start l₁ = fold start l₂ := by
  -- Walk the permutation one step at a time.
  induction p with
  -- No operands on either side.
  | nil => intro start; rfl
  -- The same first operand: fold it, then the rest by induction.
  | cons x _ ih => intro start; exact ih (word64Add start x)
  -- Two neighbours swapped: the commutative merge core swaps them.
  | swap x y l =>
    intro start
    -- Fold the two neighbours in either order: the same value.
    have h := CrdtField.swap counterMerge start y x
    exact congrArg (fun v => List.foldl word64Add v l) h
  -- Two permutations in a row.
  | trans _ _ ih₁ ih₂ => intro start; exact (ih₁ start).trans (ih₂ start)

/-- Every folded value is a 64-bit value: below `2^64`. -/
theorem word64Add_lt (a b : Word) : word64Add a b < word64Modulus := by
  -- A remainder is below the modulus, which is positive.
  unfold word64Add
  exact Nat.mod_lt _ (by decide)

/-- Folding onto a 64-bit start stays a 64-bit value. -/
theorem fold_lt : ∀ (start : Word) (ops : List Word), start < word64Modulus →
    fold start ops < word64Modulus
  -- No operands: the start itself.
  | _, [], h => h
  -- One more operand: its sum is a 64-bit value; continue.
  | start, x :: xs, _ => fold_lt (word64Add start x) xs (word64Add_lt start x)

/-- Adding zero to a 64-bit value leaves it as it is. -/
theorem word64Add_zero (v : Word) (h : v < word64Modulus) : word64Add v 0 = v := by
  -- `v + 0` is `v`, and `v` is its own remainder.
  unfold word64Add
  rw [Nat.add_zero]
  exact Nat.mod_eq_of_lt h

/-- **A zero operand is the identity.** Removing a zero operand from a run
    changes nothing, for any 64-bit base. -/
theorem zero_identity (start : Word) (h : start < word64Modulus) (pre post : List Word) :
    fold start (pre ++ 0 :: post) = fold start (pre ++ post) := by
  -- Fold through `pre`, then the zero, then `post`.
  simp only [fold, List.foldl_append, List.foldl_cons]
  -- After `pre`, the value is a 64-bit value, and adding zero keeps it.
  have hp : pre.foldl word64Add start < word64Modulus := fold_lt start pre h
  rw [word64Add_zero _ hp]

/-- The counter operands as an `OperandFold.ExactFold`: every operand folds
    exactly, folding is addition and so is applying. -/
def counterExact : OperandFold.ExactFold Word Word where
  -- Fold two operands by adding them.
  fold := word64Add
  -- Apply an operand to a value by adding it.
  apply := word64Add
  -- Every counter operand folds exactly (an `i64` sum never rounds).
  exact := fun _ => true
  -- A fold of two exact operands is exact.
  closed := by intro _ _ _ _; rfl
  -- Folding associates.
  assoc := by intro x y z _ _ _; exact word64Add_assoc x y z
  -- Applying two operands in turn equals applying their sum.
  action := by intro b x y _ _; exact word64Add_assoc b x y

/-- **Any grouping folds to the same operand.** The binary-counter grouping
    regolith's document operands use, applied to counter operands, gives the
    left-to-right fold: grouping never changes a count. -/
theorem counter_grouping (ops : List Word) :
    OperandFold.counterFold word64Add ops = OperandFold.leftFold word64Add ops :=
  -- Every operand is exact, so the binary-counter fold is the left fold.
  OperandFold.counterFold_eq_leftFold counterExact ops (by intro _ _; rfl)

/-! ## The deltas keep the count exact -/

variable {K : Type} [DecidableEq K]

/-- Remove one copy of `k` from a list of keys. -/
def drop1 (k : K) : List K → List K
  -- Nothing to remove from.
  | [] => []
  -- Found it: drop it and stop.
  | x :: xs => if x = k then xs else x :: drop1 k xs

/-- A list of keys holds each key at most once, as a key space does. -/
def Distinct : List K → Prop
  -- The empty list repeats nothing.
  | [] => True
  -- The head is not repeated later, and the tail repeats nothing.
  | x :: xs => x ∉ xs ∧ Distinct xs

/-- Removing a present key shortens the list by one. -/
theorem drop1_length (k : K) : ∀ s : List K, k ∈ s → (drop1 k s).length + 1 = s.length
  -- The empty list holds nothing.
  | [], h => absurd h (by simp)
  -- Check the head, then the tail.
  | x :: xs, h => by
    simp only [drop1]
    by_cases e : x = k
    · -- The head is the key: it is the one removed.
      rw [if_pos e]
      simp
    · -- The key is in the tail: remove it there.
      rw [if_neg e]
      have hk : k ∈ xs := by
        rcases List.mem_cons.mp h with h | h
        · exact absurd h.symm e
        · exact h
      have := drop1_length k xs hk
      simp only [List.length_cons]
      omega

/-- Removing an absent key changes nothing. -/
theorem drop1_absent (k : K) : ∀ s : List K, k ∉ s → drop1 k s = s
  -- Nothing to remove.
  | [], _ => rfl
  -- The head is not the key, and the key is not in the tail.
  | x :: xs, h => by
    have e : x ≠ k := fun e => h (by rw [e]; simp)
    have t : k ∉ xs := fun t => h (List.mem_cons.mpr (Or.inr t))
    simp only [drop1]
    rw [if_neg e, drop1_absent k xs t]

/-- Whatever `drop1` keeps was there before. -/
theorem drop1_sub (k : K) : ∀ (s : List K) (y : K), y ∈ drop1 k s → y ∈ s
  -- Nothing kept from nothing.
  | [], _, h => h
  -- The head is dropped or kept; the tail by induction.
  | x :: xs, y, h => by
    simp only [drop1] at h
    by_cases e : x = k
    · rw [if_pos e] at h
      exact List.mem_cons.mpr (Or.inr h)
    · rw [if_neg e] at h
      rcases List.mem_cons.mp h with h | h
      · exact List.mem_cons.mpr (Or.inl h)
      · exact List.mem_cons.mpr (Or.inr (drop1_sub k xs y h))

/-- In a list without repeats, removing a key leaves it absent and no repeats. -/
theorem drop1_distinct (k : K) : ∀ s : List K, Distinct s →
    k ∉ drop1 k s ∧ Distinct (drop1 k s)
  -- Nothing there.
  | [], _ => ⟨by simp [drop1], trivial⟩
  -- Check the head.
  | x :: xs, h => by
    -- The head is not repeated in the tail, and the tail has no repeats.
    obtain ⟨hx, hd⟩ := h
    simp only [drop1]
    by_cases e : x = k
    · -- The head was the key; it was not repeated, so it is gone.
      rw [if_pos e]
      exact ⟨e ▸ hx, hd⟩
    · -- The head stays; the key is removed from the tail.
      rw [if_neg e]
      obtain ⟨t1, t2⟩ := drop1_distinct k xs hd
      show k ∉ x :: drop1 k xs ∧ (x ∉ drop1 k xs ∧ Distinct (drop1 k xs))
      refine ⟨?_, ?_, t2⟩
      · intro m
        rcases List.mem_cons.mp m with m | m
        · exact e m.symm
        · exact t1 m
      · exact fun m => hx (drop1_sub k xs x m)

/-- One change a step makes to a generation's keys: a put or a delete. -/
inductive Op (κ : Type) where
  -- Put a key: a position written, or a group becoming split.
  | put (k : κ)
  -- Delete a key: a position removed, or a group settling.
  | del (k : κ)

/-- The keys after one change. A put of a present key overwrites it. -/
def applyOp (s : List K) : Op K → List K
  -- Add the key if it is not there yet.
  | .put k => if k ∈ s then s else k :: s
  -- Remove the key.
  | .del k => drop1 k s

/-- The counter operand the step writes for one change: +1 for a new key,
    −1 for a key that existed and is removed, 0 otherwise. -/
def opDelta (s : List K) : Op K → Int
  -- A put adds a key only if it was not there.
  | .put k => if k ∈ s then 0 else 1
  -- A delete removes a key only if it was there.
  | .del k => if k ∈ s then -1 else 0

/-- **One change is counted exactly.** The number of keys after a change is
    the number before plus the change's operand. -/
theorem step_exact (s : List K) (o : Op K) :
    ((applyOp s o).length : Int) = s.length + opDelta s o := by
  -- Look at the change and whether its key was there.
  cases o with
  | put k =>
    by_cases h : k ∈ s
    · -- Already there: overwritten, nothing counted.
      have a : (applyOp s (.put k)).length = s.length := by simp [applyOp, h]
      have d : opDelta s (.put k) = 0 := by simp [opDelta, h]
      omega
    · -- New: one more key, counted +1.
      have a : (applyOp s (.put k)).length = s.length + 1 := by simp [applyOp, h]
      have d : opDelta s (.put k) = 1 := by simp [opDelta, h]
      omega
  | del k =>
    by_cases h : k ∈ s
    · -- There: one key fewer, counted −1.
      have a : (applyOp s (.del k)).length + 1 = s.length := drop1_length k s h
      have d : opDelta s (.del k) = -1 := by simp [opDelta, h]
      omega
    · -- Not there: nothing removed, nothing counted.
      have a : (applyOp s (.del k)).length = s.length :=
        congrArg List.length (drop1_absent k s h)
      have d : opDelta s (.del k) = 0 := by simp [opDelta, h]
      omega

/-- A change keeps the keys free of repeats. -/
theorem step_distinct (s : List K) (o : Op K) (h : Distinct s) : Distinct (applyOp s o) := by
  -- Look at the change.
  cases o with
  | put k =>
    simp only [applyOp]
    by_cases m : k ∈ s
    · rw [if_pos m]; exact h
    · rw [if_neg m]
      show k ∉ s ∧ Distinct s
      exact ⟨m, h⟩
  | del k =>
    exact (drop1_distinct k s h).2

/-- Apply a run of changes in order. -/
def runOps (s : List K) (ops : List (Op K)) : List K := ops.foldl applyOp s

/-- The operands a run of changes writes, summed in order. -/
def opDeltas : List K → List (Op K) → Int
  -- No changes, no operands.
  | _, [] => 0
  -- The first change's operand, then the rest from the keys it leaves.
  | s, o :: os => opDelta s o + opDeltas (applyOp s o) os

/-- **Every run is counted exactly.** Starting from the true number of keys,
    adding every operand gives the true number of keys at the end. -/
theorem run_exact : ∀ (s : List K) (ops : List (Op K)),
    ((runOps s ops).length : Int) = s.length + opDeltas s ops
  -- No changes: the count is the count.
  | s, [] => by simp [runOps, opDeltas]
  -- One change counted exactly, then the rest by induction.
  | s, o :: os => by
    have h1 := step_exact s o
    have h2 := run_exact (applyOp s o) os
    simp only [runOps, List.foldl_cons, opDeltas] at h2 ⊢
    omega

/-- The split count's step for one group: the group becomes split (a put of
    its key) or not (a delete of it). -/
def splitOp (g : K) (splitAfter : Bool) : Op K := if splitAfter then .put g else .del g

/-- **The split count's operand.** It is +1 when a group goes from settled to
    split, −1 when it settles, and 0 when it stays as it was. -/
theorem split_delta (s : List K) (g : K) (splitAfter : Bool) :
    opDelta s (splitOp g splitAfter) =
      (if splitAfter then 1 else 0) - (if g ∈ s then 1 else 0) := by
  -- Check each of the four cases.
  cases splitAfter <;> by_cases h : g ∈ s <;> simp [splitOp, opDelta, h] <;> omega

/-- **The guard is needed.** A step that writes −1 for every delete, whether
    the key was there or not, drifts: one delete of an absent key leaves the
    count at −1 over an empty generation. -/
theorem blind_delete_drifts :
    ((applyOp ([] : List Nat) (.del 0)).length : Int) ≠ ([] : List Nat).length + (-1) := by
  -- Zero keys remain, but the count says −1.
  decide

end ViewCounters
