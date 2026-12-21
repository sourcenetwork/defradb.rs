/-!
# RobustPruneBlocks: checking candidates in blocks keeps the same edges

The story, in plain words. RobustPrune picks a node's out-edges. It walks the
candidates nearest first and keeps one unless an edge it already kept covers
it, and it stops once it has kept `max`. Checking one candidate against every
kept edge, one candidate at a time, reads each kept edge again for every
candidate, which is most of a DiskANN merge.

So the code checks candidates in blocks. For each block it first works out,
for every candidate in it, whether an edge kept before the block covers it,
reading each of those edges once for the whole block. Then it walks the block
in order, and a candidate the earlier edges did not cover is checked only
against the edges kept inside the block so far.

Candidates are also placed into copy-group slots before the walk: a slot is
`left` (skipped), `selected` (kept without any cover test), or `distinct`
(covered only by the strict test). This is how copies of one vector stay
reachable without letting a large copy group fill every edge slot: copies are
never covered by another edge, the base's copy group selects at most half of
`max` slots (rounding up), rotating with the base id, and another vector's
copy group puts forward one representative by rotation, which is `distinct`
like a lone neighbour and so covered or kept by the same test, the rest of its
group being `left`. A distinct candidate is covered only when an edge is `alpha` times *strictly* closer to it than the
base is; with `≤`, a candidate exactly at the boundary (`alpha² · d == d(base,
c) > 0`) is dropped, while with `<` it is kept.

A tiny example. Kept so far: [e]. Block: [c1, c2]. First: does e cover c1?
does e cover c2? Then c1: covered by e, or by nothing kept in this block yet.
If c1 is kept, c2 is checked against e (already known) and against c1.

What must never happen: the blocked walk keeps a different list of edges
than the one-at-a-time walk, for any cut of the candidates into blocks
(`blocked_eq_sequential`). A walk that skips the in-block check keeps a covered
edge (`no_since_keeps_a_covered_edge`).

What covers what is left abstract (`covers`), and the slot rule is abstract
(`slot`), so the result holds whatever distance and `alpha` decide it.

Rust anchors: `RobustPrune::keep`
(`crates/database/db/src/index/vector/engine/select/robust_prune.rs`), whose blocks are
`pool.chunks(BLOCK)` and whose copy-group slots come from `RobustPrune::copy_slots`;
`squared_euclidean_block`
(`crates/foundation/defra-core/src/vector/kernel/mod.rs`) computes the distances behind
the before-the-block answers, bit-equal per pair to `squared_euclidean`
(`crates/foundation/defra-core/tests/integration/vector_kernel.rs` `a_block_is_bit_equal_to_each_pair`).
The Rust loop over earlier edges stops measuring a candidate once an edge
covers it (`distances` sizes the block call to the candidates still
open), and stops altogether once every candidate of the block is covered; an
answer that is already "covered" stays so, which is why the full `any` below
is the same answer (`skipping_covered_eq_any`). Copies of the base never enter
that loop: their slot decides them separately.

The strict cover test and the copy slots (the second half of this file). An
edge covers a distinct candidate only if it is `alpha` times *strictly* closer
to it than the base is. With `≤`, a candidate that is an exact copy of the base
(distance 0 to it) is covered by any kept edge that is a copy too (`0 ≤ 0`),
so the copies of one vector drop their edges to each other and all but one
become unreachable (`loose_drops_a_copy_of_the_base`). With `slot = selected`,
copies are kept up to `max` and up to the group's window (`selected_keeps_every_copy`);
a copy group larger than `max` takes only `max.div_ceil 2` slots
(`window_caps_a_copy_group`), rotating across base ids so each member is in some
window (`window_rotates_over_every_member`); a base above every member takes the
last members, so a group grown in ascending id order keeps its newest members
reachable (`top_window_takes_the_newest`). A distinct candidate on the strict
boundary is kept (`strict_keeps_a_distinct_tie`), while a loose test drops it
(`loose_drops_a_distinct_tie`).
-/

namespace RobustPruneBlocks

/-- Where a candidate sits in its copy group: skipped, kept outright, or kept
unless an earlier edge covers it. -/
inductive Slot where
  | left
  | selected
  | distinct
  deriving DecidableEq

variable {α : Type} (covers : α → α → Bool) (slot : α → Slot) (max : Nat)

-- One candidate, one at a time: kept unchanged once `max` are kept; a `left`
-- copy is skipped; a `selected` copy joins the list; a `distinct` candidate is
-- skipped when a kept edge covers it, otherwise it joins the end of the list.
def step (kept : List α) (c : α) : List α :=
  if max ≤ kept.length then kept
  else match slot c with
    | .left => kept
    | .selected => kept ++ [c]
    | .distinct => if kept.any (fun e => covers e c) then kept else kept ++ [c]

-- RobustPrune as the paper writes it: every candidate in order, from nothing.
def sequential (candidates : List α) : List α :=
  candidates.foldl (step covers slot max) []

-- One candidate inside a block that began with `before` kept. `cf` carries the
-- precomputed slot and the answer for the edges in `before`; only the edges
-- kept since the block began (`kept.drop before.length`) are checked now, and
-- only for a distinct candidate.
def inner (before : List α) (kept : List α) (cf : α × Slot × Bool) : List α :=
  if max ≤ kept.length then kept
  else match cf.2.1 with
    | .left => kept
    | .selected => kept ++ [cf.1]
    | .distinct =>
      if cf.2.2 || (kept.drop before.length).any (fun e => covers e cf.1) then kept
      else kept ++ [cf.1]

-- How the Rust code answers "covered by an edge kept before the block?" for
-- one candidate: it goes through the edges in order, and once one edge covers
-- the candidate it stops asking the later ones (`flag` stays true).
def coveredSkipping (c : α) (edges : List α) : Bool :=
  edges.foldl (fun flag e => if flag then flag else covers e c) false

-- Asking a covered candidate nothing more gives the same answer as asking every
-- edge: the candidate is covered exactly when some edge covers it.
theorem skipping_covered_eq_any (c : α) (edges : List α) :
    coveredSkipping covers c edges = edges.any (fun e => covers e c) := by
  unfold coveredSkipping
  suffices h : ∀ flag : Bool, edges.foldl (fun flag e => if flag then flag else covers e c) flag
      = (flag || edges.any (fun e => covers e c)) by
    simpa using h false
  induction edges with
  | nil => intro flag; simp
  | cons e rest ih =>
    intro flag
    cases flag <;> simp [List.foldl_cons, ih]

-- One block: nothing to do once `max` are kept; otherwise answer "covered by
-- an edge kept before the block?" for every candidate, then walk the block.
def blockStep (before : List α) (block : List α) : List α :=
  if max ≤ before.length then before
  else (block.map (fun c => (c, slot c, before.any (fun e => covers e c)))).foldl
    (inner covers max before) before

-- RobustPrune in blocks: every block in order, from nothing.
def blocked (blocks : List (List α)) : List α :=
  blocks.foldl (blockStep covers slot max) []

-- A step only ever adds to the end of the kept list.
theorem step_extends (kept : List α) (c : α) :
    ∃ s, step covers slot max kept c = kept ++ s := by
  unfold step
  by_cases h : max ≤ kept.length
  · simp only [h, if_true]
    exact ⟨[], by simp⟩
  · simp only [h, if_false]
    cases slot c with
    | left => exact ⟨[], by simp⟩
    | selected => exact ⟨[c], rfl⟩
    | distinct =>
      by_cases hc : kept.any (fun e => covers e c)
      · simp only [hc, if_true]
        exact ⟨[], by simp⟩
      · simp only [hc, if_false]
        exact ⟨[c], rfl⟩

-- Inside a block, a candidate's step is the one-at-a-time step: the kept list
-- is the edges from before the block plus those kept since, and for a distinct
-- candidate "covered by any of them" is "covered by one from before, or by one
-- since".
theorem inner_eq_step (before s : List α) (c : α) :
    inner covers max before (before ++ s) (c, slot c, before.any (fun e => covers e c))
      = step covers slot max (before ++ s) c := by
  have hdrop : (before ++ s).drop before.length = s := List.drop_left before s
  unfold inner step
  by_cases h : max ≤ (before ++ s).length
  · simp only [h, if_true]
  · simp only [h, if_false]
    cases slot c with
    | left => rfl
    | selected => rfl
    | distinct =>
      simp only [hdrop, List.any_append]

-- Walking a whole block with precomputed answers is walking it one at a
-- time, from any kept list that begins with the block's starting edges.
theorem fold_inner (before : List α) (block : List α) :
    ∀ s, (block.map (fun c => (c, slot c, before.any (fun e => covers e c)))).foldl
        (inner covers max before) (before ++ s)
      = block.foldl (step covers slot max) (before ++ s) := by
  induction block with
  | nil => intro s; rfl
  | cons c rest ih =>
    intro s
    obtain ⟨t, ht⟩ := step_extends covers slot max (before ++ s) c
    simp only [List.map_cons, List.foldl_cons]
    rw [inner_eq_step, ht, List.append_assoc, ih (s ++ t), ← List.append_assoc, ← ht]

-- Once `max` edges are kept, no candidate changes anything.
theorem fold_full (block : List α) :
    ∀ kept, max ≤ kept.length → block.foldl (step covers slot max) kept = kept := by
  induction block with
  | nil => intro kept _; rfl
  | cons c rest ih =>
    intro kept h
    simp only [List.foldl_cons, step, h, if_true]
    exact ih kept h

-- One block of the blocked walk is that block walked one at a time.
theorem blockStep_eq (before block : List α) :
    blockStep covers slot max before block = block.foldl (step covers slot max) before := by
  unfold blockStep
  by_cases h : max ≤ before.length
  · simp only [h, if_true]
    exact (fold_full covers slot max block before h).symm
  · simp only [h, if_false]
    have hh := fold_inner covers slot max before block []
    simp only [List.append_nil] at hh
    exact hh

-- However the candidates are cut into blocks, the blocked walk keeps exactly
-- the edges the one-at-a-time walk keeps.
theorem blocked_eq_sequential (blocks : List (List α)) :
    blocked covers slot max blocks = sequential covers slot max blocks.flatten := by
  unfold blocked sequential
  rw [List.foldl_flatten]
  congr 1
  funext before block
  exact blockStep_eq covers slot max before block

-- The bug the in-block check prevents: a block walk that trusts only the
-- answers from before the block, for a distinct candidate.
def blockStepNoSince (before : List α) (block : List α) : List α :=
  if max ≤ before.length then before
  else block.foldl (fun kept c =>
    if max ≤ kept.length then kept
    else if before.any (fun e => covers e c) then kept
    else kept ++ [c]) before

-- Without it the law fails: two copies of one vector in one block are both
-- kept, though the first covers the second.
theorem no_since_keeps_a_covered_edge :
    [[0, 0]].foldl (blockStepNoSince (fun e c : Nat => e == c) 64) []
        = [0, 0] ∧
    sequential (fun e c : Nat => e == c) (fun _ => Slot.distinct) 64 [0, 0] = [0] := by
  decide

/-! ## Strict cover and copy slots -/

-- A candidate is its squared distance to the base and its vector, here one
-- number so that two copies are equal.
abbrev Cand := Nat × Nat

-- Distance between two vectors of the toy space.
def dist (x y : Nat) : Nat := (x - y) + (y - x)

-- RobustPrune's cover test as the code writes it: `alpha² · d(edge, c) < d(base, c)`.
def coversStrict (a : Nat) (e c : Cand) : Bool := a * dist e.2 c.2 < c.1

-- The test before the fix, with `≤`.
def coversLoose (a : Nat) (e c : Cand) : Bool := a * dist e.2 c.2 ≤ c.1

-- A candidate at distance 0 from the base is covered by no edge.
theorem strict_never_covers_a_copy_of_the_base (a : Nat) (e c : Cand) (h : c.1 = 0) :
    coversStrict a e c = false := by
  simp [coversStrict, h]

-- Copies of the base are all kept by their slots, up to `max`.
theorem selected_keeps_every_copy (a max : Nat) :
    ∀ (cs kept : List Cand), kept.length ≤ max →
      cs.foldl (step (coversStrict a) (fun _ => Slot.selected) max) kept
        = kept ++ cs.take (max - kept.length) := by
  intro cs
  induction cs with
  | nil => intro kept _; simp
  | cons c rest ih =>
    intro kept hlen
    by_cases hfull : max ≤ kept.length
    · have h0 : max - kept.length = 0 := by omega
      simp only [List.foldl_cons, step, hfull, if_true]
      rw [ih kept hlen, h0]
      simp
    · have hstep : step (coversStrict a) (fun _ => Slot.selected) max kept c = kept ++ [c] := by
        simp [step, hfull]
      obtain ⟨n, hn⟩ : ∃ n, max - kept.length = n + 1 := ⟨max - kept.length - 1, by omega⟩
      simp only [List.foldl_cons, hstep]
      rw [ih (kept ++ [c]) (by simp; omega), hn]
      have : max - (kept ++ [c]).length = n := by simp; omega
      rw [this]
      simp

-- The bug the strict test fixes: with `≤` two copies of the base's vector are
-- one edge, the second covered by the first (`0 ≤ 0`).
theorem loose_drops_a_copy_of_the_base :
    sequential (coversLoose 1) (fun _ : Cand => Slot.distinct) 64 [(0, 7), (0, 7)] = [(0, 7)] := by
  decide

theorem strict_keeps_both_copies_of_the_base :
    sequential (coversStrict 1) (fun _ : Cand => Slot.distinct) 64 [(0, 7), (0, 7)]
      = [(0, 7), (0, 7)] := by
  decide

-- A distinct candidate exactly at the strict boundary (`alpha² · d == to_base`)
-- is kept by `<`; a loose test drops it.
theorem strict_keeps_a_distinct_tie :
    coversStrict 1 (0, 0) (1, 1) = false ∧ coversLoose 1 (0, 0) (1, 1) = true := by
  decide

theorem loose_drops_a_distinct_tie :
    sequential (coversLoose 1) (fun _ : Cand => Slot.distinct) 64 [(0, 0), (1, 1)] = [(0, 0)]
      ∧ sequential (coversStrict 1) (fun _ : Cand => Slot.distinct) 64 [(0, 0), (1, 1)]
        = [(0, 0), (1, 1)] := by
  decide

-- A copy slot `left` drops the copy even when it is a candidate of its own.
-- Copies are separate nodes: the old rule let one copy cover another, while
-- the new rule decides them by their slot, never by cover.
def copyGroup : List Cand := [(0, 7), (0, 7), (0, 7)]

-- The `selected` window keeps at most `window` members of a copy group `count`
-- long: positions `(pos + count - start) % count < window`. For `count = 30`
-- and `window = 12` (`max = 24`, `div_ceil 24 2 = 12`) exactly 12 are selected,
-- and rotating `start` through every member selects every position at least
-- once.
def inWindow (window start count pos : Nat) : Bool :=
  (pos + count - start) % count < window

theorem window_caps_a_copy_group :
    ((List.range 30).filter (fun pos => inWindow 12 0 30 pos)).length = 12 := by
  decide

theorem window_rotates_over_every_member :
    ((List.range 30).filter (fun start =>
      ((List.range 30).filter (fun pos => inWindow 12 start 30 pos)).length = 12)).length
      = 30 := by
  decide

theorem window_covers_every_position :
    ((List.range 30).any (fun start =>
      inWindow 12 start 30 29)) = true := by
  decide

-- Where the base's window starts, given how many of the group's members have an
-- id below the base's (`below`): at the first member above the base, wrapping
-- around the group; a base above every member (`below = count`) takes the last
-- `window` members rather than wrapping to the first.
def windowStart (window count below : Nat) : Nat :=
  if below = count then count - window else below

-- Whichever of the group's `below` positions the base falls at, exactly
-- `window` members are selected.
theorem start_selects_a_full_window :
    ((List.range 31).all (fun below =>
      ((List.range 30).filter (fun pos =>
        inWindow 12 (windowStart 12 30 below) 30 pos)).length = 12)) = true := by
  decide

-- A base above every member selects the newest one. A group grown in ascending
-- id order, each member linked to the members before it, thus gives every
-- member an in-edge from the next. Wrapping to the first members, as
-- `windowStart` once did (`start = below % count = 0`), left the newest
-- members of a group of more than `2 · window` without one
-- (`wrapped_window_misses_the_newest`).
theorem top_window_takes_the_newest (window count : Nat) (hw : 0 < window) (hc : 0 < count) :
    inWindow window (windowStart window count count) count (count - 1) = true := by
  unfold inWindow windowStart
  simp only [if_true]
  by_cases h : window ≤ count
  · have e : count - 1 + count - (count - window) = count + (window - 1) := by omega
    rw [e, Nat.add_mod_left, Nat.mod_eq_of_lt (by omega)]
    simp only [decide_eq_true_eq]
    omega
  · have e : count - window = 0 := by omega
    rw [e, Nat.sub_zero, Nat.add_comm (count - 1) count, Nat.add_mod_left]
    rw [Nat.mod_eq_of_lt (by omega)]
    simp only [decide_eq_true_eq]
    omega

theorem wrapped_window_misses_the_newest :
    inWindow 12 0 30 29 = false := by
  decide

-- Another vector's copy group has one representative, chosen by rotation: it
-- is the only member the cover test sees, the others are `left`.
def representative (count rep pos : Nat) : Slot :=
  if pos = rep % count then Slot.distinct else Slot.left

theorem one_representative_per_group :
    ((List.range 30).all (fun rep =>
      ((List.range 30).filter (fun pos => representative 30 rep pos = Slot.distinct)).length
        = 1)) = true := by
  decide

-- The cover test judges the representative as it would a lone neighbour. Edge
-- `1` covers the group of `2` and `3` (ids stand for candidates, `2` is the
-- representative): the group is dropped, where keeping the representative
-- outright (`selected`) crowded out the edges after it.
theorem a_covered_representative_is_dropped :
    sequential (fun e c : Nat => e == 1 && c ≥ 2)
      (fun c => if c = 1 then Slot.distinct else if c = 2 then Slot.distinct else Slot.left)
      4 [1, 2, 3] = [1] ∧
    sequential (fun e c : Nat => e == 1 && c ≥ 2)
      (fun c => if c = 1 then Slot.distinct else if c = 2 then Slot.selected else Slot.left)
      4 [1, 2, 3] = [1, 2] := by
  decide

-- With a window smaller than the group, a copy outside the window is left
-- (`Slot.left`), so the group never fills the edge list.
theorem left_slot_drops_a_copy :
    sequential (coversStrict 1) (fun _ : Cand => Slot.left) 64 copyGroup = [] := by
  decide

end RobustPruneBlocks
