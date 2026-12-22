/-!
# Folding a full-text index's statistics operands

The story. A full-text index keeps two corpus totals: how many documents it
holds and how long their indexed fields are together. Each total lives in a few
"shard" values, and a writer never reads or rewrites a shard. It appends a small
pending note to it instead, a pair of whole numbers: "add this many documents,
add this much length". A note can be negative, because a deleted document takes
its length away. A read adds the notes to what the shard held, one at a time, in
commit order. Each number is a signed 128-bit integer, and an addition that would
leave that range is refused: the whole read fails, rather than wrap around.

Left alone the notes pile up, and every read adds every note since the last
flush, so a statistics read got slower as the collection was written (#4335).
The merge operator can now fold two neighbouring notes into one note ahead of
time (`partial_merge`), which the store may do to any two adjacent notes, in any
grouping, whenever it likes. The fold adds the two notes' numbers, but only when
the two notes in each pair of numbers lean the same way (both zero or positive,
or both zero or negative); otherwise it declines and the two notes stay as they
were.

Who acts: the store, folding adjacent notes in any grouping, and a reader,
adding what is left to the shard's value. What can happen: any number of notes,
of any signs, any grouping of folds, a base value anywhere in range. What must
never happen: a read that gives a different answer, or a different refusal,
because notes were folded first.

Why same-direction only. Two notes that lean opposite ways can cancel. Take a
base at the very top of the range, a note of +1 then a note of -1. Added one at a
time the first addition overflows and the read is refused. Folded first they make
a note of 0, which overflows nowhere, so the refusal would vanish. Two notes that
lean the same way never do that: every partial sum lies between the base and the
final sum, so if the final sum is in range every partial sum is too, and if it is
not the sequence refuses as the single sum does.

`apply_fold` is the law for one pair, and `fold_tree_applies_like_one_at_a_time`
extends it to any grouping of a run. The model is total about what it does not
cover: a fold that declines is simply not a fold, so it needs no law.

The Rust this models: `crates/engine/storage/src/backends/regolith/merge/mod.rs`,
the `STATS` branch of `DefraMergeOperator::partial_merge` (`fold`) and of
`DefraMergeOperator::full_merge` (`apply`).
-/

namespace StatsOperandFold -- Keep these names local to this proof.

/-- The edge of an `i128`: numbers run from `-bound` up to, not including, `bound`. -/
def bound : Int := 2 ^ 127 -- Two to the 127th power.

/-- A number fits in an `i128`. -/
def InRange (x : Int) : Prop := -bound ≤ x ∧ x < bound -- Between the two edges.

/-- A statistics value or note: a document count and a total field length. -/
structure Stats where -- The two whole numbers `stats_delta` writes.
  docs : Int -- How many documents.
  len : Int -- How much field length.

/-- The decision is computable, so `if` can use it. -/
instance (x : Int) : Decidable (InRange x) := by -- Two comparisons.
  unfold InRange -- Look at the definition.
  infer_instance -- An `and` of decidable parts.

/-- Both numbers of a note or value fit in an `i128`, as decoded bytes always do. -/
def Valid (s : Stats) : Prop := InRange s.docs ∧ InRange s.len -- Each number in range.

/-- Add a note to a value: both sums must stay in range, or the whole add is refused.
    This is `checked_add` on the document count and on the length. -/
def applyStats (v d : Stats) : Option Stats := -- `none` is a refusal.
  if InRange (v.docs + d.docs) ∧ InRange (v.len + d.len) then -- Neither sum overflows.
    some ⟨v.docs + d.docs, v.len + d.len⟩ -- The two sums.
  else none -- An overflow refuses the read.

/-- Two numbers lean the same way: one is zero, or both are positive, or both are not. -/
def SameDirection (a b : Int) : Prop := a = 0 ∨ b = 0 ∨ (0 < a ↔ 0 < b) -- `same_direction`.

/-- The decision is computable, so `if` can use it. -/
instance (a b : Int) : Decidable (SameDirection a b) := by -- Each part is decidable.
  unfold SameDirection -- Look at the definition.
  infer_instance -- An `or` of decidable parts.

/-- Fold a later note into an earlier one: add them, but only when each pair of numbers
    leans the same way. `none` means the two notes stay as they are. -/
def foldStats (l r : Stats) : Option Stats := -- `partial_merge` on two `STATS` notes.
  if SameDirection l.docs r.docs ∧ SameDirection l.len r.len then -- Neither pair can cancel.
    applyStats l r -- Adding the notes is adding a note to a value.
  else none -- Opposite leanings do not fold.

/-- Add a run of notes to a value one at a time, in order, as a read does. -/
def applyAll (v : Stats) : List Stats → Option Stats -- Left to right.
  | [] => some v -- No notes: the value is what it was.
  | d :: ds => -- The next note.
    match applyStats v d with -- Add it.
    | some w => applyAll w ds -- Carry on with the new value.
    | none => none -- A refusal ends the read.

/-- A run of notes with the grouping the store folded them in: a note, or two groups
    folded together. -/
inductive Run where -- Every shape of folding.
  | leaf (s : Stats) -- A note nobody folded.
  | node (l r : Run) -- Two neighbouring groups, folded.

/-- The notes of a group, in commit order. -/
def Run.notes : Run → List Stats -- Left to right.
  | .leaf s => [s] -- One note.
  | .node l r => l.notes ++ r.notes -- Left group, then right group.

/-- The one note a group folds to, if every fold in it agrees to fold. -/
def Run.folded : Run → Option Stats -- Bottom up.
  | .leaf s => some s -- A lone note is itself.
  | .node l r => -- Fold the two groups' notes.
    match l.folded, r.folded with -- Each side first.
    | some a, some b => foldStats a b -- Then the pair.
    | _, _ => none -- A side that did not fold ends it.

/-- Every note of a group is a valid note. -/
def Run.AllValid : Run → Prop -- Left to right.
  | .leaf s => Valid s -- A note.
  | .node l r => l.AllValid ∧ r.AllValid -- Both groups.

/-- Adding a note to a value gives a valid value, whatever the note. -/
theorem applyStats_valid (v d f : Stats) (h : applyStats v d = some f) : Valid f := by
  -- A successful add has both sums in range.
  unfold applyStats at h -- Open the add.
  split at h -- Did both sums fit?
  · -- They did, so `f` is the pair of sums.
    cases h -- `f` is those sums.
    assumption -- And both are in range.
  · -- A refusal is not `some`.
    cases h -- Nothing to prove.

/-- A pair that folds to a valid note. -/
theorem foldStats_valid (l r f : Stats) (h : foldStats l r = some f) : Valid f := by
  -- A fold is an add, so its result is valid.
  unfold foldStats at h -- Open the fold.
  split at h -- Did the pair lean the same way?
  · exact applyStats_valid l r f h -- Yes: it was an add.
  · cases h -- No: a decline is not `some`.

/-- **One pair.** If two valid notes fold to one note, then adding the folded note to
    any valid value gives exactly what adding the two in turn gives, a refusal
    included. -/
theorem apply_fold (v l r f : Stats) (hv : Valid v) (hl : Valid l) (hr : Valid r)
    (h : foldStats l r = some f) :
    (applyStats v l).bind (fun w => applyStats w r) = applyStats v f := by
  -- A fold that succeeded leaned the same way and added without overflow.
  unfold foldStats at h -- Open the fold.
  split at h -- Did the pair lean the same way?
  · rename_i same -- They did.
    unfold applyStats at h -- The fold is an add.
    split at h -- Did the sums fit?
    · rename_i fits -- They did, so `f` is the pair of sums.
      cases h -- `f` is those sums.
      -- Both sides are an `if` on range checks: compare every case.
      obtain ⟨hv0, hv1⟩ := hv -- Unpack the base.
      obtain ⟨hl0, hl1⟩ := hl -- Unpack the earlier note.
      obtain ⟨hr0, hr1⟩ := hr -- Unpack the later note.
      unfold applyStats InRange SameDirection at * -- Open every definition.
      repeat' split -- Split every range check.
      all_goals first | omega | (simp_all <;> omega) -- Settle each case by arithmetic.
    · cases h -- The sums overflowed: not `some`.
  · cases h -- A decline is not `some`.

/-- Folding groups gives a valid note. -/
theorem Run.folded_valid : ∀ (t : Run) (f : Stats), t.AllValid → t.folded = some f → Valid f
  -- A lone note is valid because the group says so.
  | .leaf s, f, hv, h => by
    simp only [Run.folded, Option.some.injEq] at h -- `f` is the note.
    cases h -- Name it.
    exact hv -- It is valid.
  -- Two groups: the pair's fold is valid.
  | .node l r, f, hv, h => by
    simp only [Run.folded] at h -- Open the fold.
    cases hl : l.folded <;> cases hr : r.folded <;> simp [hl, hr] at h -- Both sides folded.
    exact foldStats_valid _ _ f h -- Their fold is valid.

/-- **Any grouping.** If a run of valid notes folds, in whatever grouping the store
    chose, to one note, then adding that note to any valid value gives exactly what
    adding the run's notes one at a time gives, a refusal included. -/
theorem fold_tree_applies_like_one_at_a_time :
    ∀ (t : Run) (f : Stats), t.AllValid → t.folded = some f →
      ∀ v : Stats, Valid v → applyAll v t.notes = applyStats v f
  -- A lone note: adding the run adds that note.
  | .leaf s, f, _, h, v, _ => by
    simp only [Run.folded, Option.some.injEq] at h -- `f` is the note.
    cases h -- Name it.
    unfold Run.notes applyAll -- Open both sides.
    cases applyStats v s <;> rfl -- A refusal or a value, the same either way.
  -- Two groups: use the law for the pair of folded notes.
  | .node l r, f, hv, h, v, hvv => by
    simp only [Run.folded] at h -- Open the fold.
    cases hl : l.folded with -- Did the left group fold?
    | none => simp [hl] at h -- No: then the whole fold is not `some`.
    | some a => -- Yes, to `a`.
      cases hr : r.folded with -- Did the right group fold?
      | none => simp [hl, hr] at h -- No.
      | some b => -- Yes, to `b`.
        simp only [hl, hr] at h -- The whole fold is the fold of `a` and `b`.
        have ha := Run.folded_valid l a hv.1 hl -- `a` is valid.
        have hb := Run.folded_valid r b hv.2 hr -- `b` is valid.
        have pair := apply_fold v a b f hvv ha hb h -- The law for one pair.
        -- The two groups' notes, in turn: left group first.
        have left := fold_tree_applies_like_one_at_a_time l a hv.1 hl v hvv
        unfold Run.notes -- The node's notes are both groups' notes.
        -- Adding a joined list adds the first, then the second.
        have append : ∀ (xs ys : List Stats) (w : Stats),
            applyAll w (xs ++ ys) = (applyAll w xs).bind (fun u => applyAll u ys) := by
          intro xs ys w -- Any two lists and base.
          induction xs generalizing w with -- Walk the first list.
          | nil => rfl -- No notes: nothing happens before the second list.
          | cons x xs ih => -- One note, then the rest.
            simp only [applyAll, List.cons_append] -- Open one step.
            cases applyStats w x with -- Did the note fit?
            | none => rfl -- A refusal ends it either way.
            | some u => exact ih u -- A value carries on with the rest.
        rw [append, left] -- The left group first, as its folded note.
        cases hw : applyStats v a with -- Did the left note fit?
        | none => -- A refusal: both sides refuse.
          rw [← pair] -- Use the law for the pair.
          simp [hw] -- The refusal reaches the result.
        | some w => -- A new value `w`.
          have hwv := applyStats_valid v a w hw -- `w` is valid.
          have right := fold_tree_applies_like_one_at_a_time r b hv.2 hr w hwv
          rw [← pair] -- Use the law for the pair.
          simp [hw, right] -- The right group continues from `w`.

/-- Notes that lean opposite ways never fold. -/
theorem opposite_directions_refused (l r : Stats) (hl : 0 < l.docs) (hr : r.docs < 0) :
    foldStats l r = none := by
  -- The document counts lean opposite ways, so the guard fails.
  unfold foldStats SameDirection -- Open the guard.
  rw [if_neg] -- The guard is false.
  omega -- A positive and a negative count do not lean together.

/-- **Why only like-directed notes fold.** At the top of the range, a note of +1 then a
    note of -1 is refused one at a time, but their sum is a note of 0 that no value
    refuses: folding them would hide the overflow. -/
theorem cancelling_notes_would_hide_an_overflow :
    let top : Stats := ⟨bound - 1, 0⟩ -- The largest document count.
    let up : Stats := ⟨1, 0⟩ -- One more document.
    let down : Stats := ⟨-1, 0⟩ -- One fewer.
    (applyStats top up).bind (fun w => applyStats w down) = none ∧
      applyStats top ⟨up.docs + down.docs, up.len + down.len⟩ = some top := by
  -- Unfold the add and let arithmetic decide each side.
  intro top up down -- Name the three notes.
  have pos : 0 < bound := by unfold bound; exact_mod_cast Nat.pow_pos (n := 127) (by decide) -- The range has room above zero.
  constructor -- Two claims.
  · -- One at a time: the first add overflows.
    unfold applyStats -- Open the add.
    rw [if_neg] -- The range check fails.
    · rfl -- So the add is refused.
    · intro hc -- Suppose it fit.
      unfold InRange at hc -- Open the range.
      simp only [top, up] at hc -- Name the numbers.
      omega -- The top plus one is not below the top.
  · -- Folded: the sum is zero.
    unfold applyStats -- Open the add.
    rw [if_pos] -- The range check holds.
    · simp only [top, up, down] -- Name the numbers.
      simp only [Option.some.injEq, Stats.mk.injEq] -- Compare the two numbers of each side.
      constructor <;> omega -- The sums are the top and zero.
    · unfold InRange -- Open the range.
      simp only [top, up, down] -- Name the numbers.
      omega -- Both sums are in range.

end StatsOperandFold -- End the statistics fold rules.
