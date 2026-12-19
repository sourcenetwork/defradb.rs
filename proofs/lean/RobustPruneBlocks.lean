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

A tiny example. Kept so far: [e]. Block: [c1, c2]. First: does e cover c1?
does e cover c2? Then c1: covered by e, or by nothing kept in this block yet.
If c1 is kept, c2 is checked against e (already known) and against c1.

What must never happen: the blocked walk keeps a different list of edges
than the one-at-a-time walk, for any cut of the candidates into blocks
(`blocked_eq_sequential`). A walk that skips the in-block check keeps a covered
edge (`no_since_keeps_a_covered_edge`).

What covers what is left abstract (`covers`), so the result holds whatever
distance and `alpha` decide it.

Rust anchors: `RobustPrune::keep`
(`crates/database/db/src/index/vector/engine/select/robust_prune.rs`), whose blocks are
`pool.chunks(BLOCK)`; `squared_euclidean_block`
(`crates/foundation/defra-core/src/vector/kernel/mod.rs`) computes the distances behind
the before-the-block answers, bit-equal per pair to `squared_euclidean`
(`crates/foundation/defra-core/tests/integration/vector_kernel.rs` `a_block_is_bit_equal_to_each_pair`).
The Rust loop over earlier edges stops measuring a candidate once an edge
covers it (`distances` sizes the block call to the candidates still
open), and stops altogether once every candidate of the block is covered; an
answer that is already "covered" stays so, which is why the full `any` below
is the same answer (`skipping_covered_eq_any`).

The cover test is strict (the second half of this file). An edge covers a
candidate only if it is `alpha` times *strictly* closer to it than the base is.
With `≤`, a candidate that is an exact copy of the base (distance 0 to it) is
covered by any kept edge that is a copy too (`0 ≤ 0`), so the copies of one
vector drop their edges to each other and all but one become unreachable
(`loose_drops_a_copy_of_the_base`). With `<` a copy of the base is never covered
(`strict_never_covers_a_copy_of_the_base`), so all of them are kept up to `max`
(`strict_keeps_every_copy_of_the_base`), while a copy of another candidate that
is not a copy of the base is still covered
(`strict_still_covers_a_copy_of_a_kept_edge`). The cost: a group of more than
`max` copies fills the edge list with copies.
-/

namespace RobustPruneBlocks

variable {α : Type} (covers : α → α → Bool) (max : Nat)

-- One candidate, one at a time: kept unchanged once `max` are kept or when a
-- kept edge covers it; otherwise it joins the end of the kept list.
def step (kept : List α) (c : α) : List α :=
  if max ≤ kept.length then kept
  else if kept.any (fun e => covers e c) then kept
  else kept ++ [c]

-- RobustPrune as the paper writes it: every candidate in order, from nothing.
def sequential (candidates : List α) : List α :=
  candidates.foldl (step covers max) []

-- One candidate inside a block that began with `before` kept. `flag` is the
-- precomputed answer for the edges in `before`; only the edges kept since
-- the block began (`kept.drop before.length`) are checked now.
def inner (before : List α) (kept : List α) (cf : α × Bool) : List α :=
  if max ≤ kept.length then kept
  else if cf.2 || (kept.drop before.length).any (fun e => covers e cf.1) then kept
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
  -- generalise the starting flag: a fold from `flag` is `flag || any`
  suffices h : ∀ flag : Bool, edges.foldl (fun flag e => if flag then flag else covers e c) flag
      = (flag || edges.any (fun e => covers e c)) by
    simpa using h false
  induction edges with
  | nil => intro flag; simp
  | cons e rest ih =>
    intro flag
    -- one edge: a covered flag stays covered, an open one takes this edge's answer
    cases flag <;> simp [List.foldl_cons, ih]

-- One block: nothing to do once `max` are kept; otherwise answer "covered by
-- an edge kept before the block?" for every candidate, then walk the block.
def blockStep (before : List α) (block : List α) : List α :=
  if max ≤ before.length then before
  else (block.map (fun c => (c, before.any (fun e => covers e c)))).foldl
    (inner covers max before) before

-- RobustPrune in blocks: every block in order, from nothing.
def blocked (blocks : List (List α)) : List α :=
  blocks.foldl (blockStep covers max) []

-- A step only ever adds to the end of the kept list.
theorem step_extends (kept : List α) (c : α) :
    ∃ s, step covers max kept c = kept ++ s := by
  unfold step
  -- each branch keeps the list or appends the candidate
  split
  · exact ⟨[], by simp⟩
  · split
    · exact ⟨[], by simp⟩
    · exact ⟨[c], rfl⟩

-- Inside a block, a candidate's step is the one-at-a-time step: the kept list
-- is the edges from before the block plus those kept since, and "covered by
-- any of them" is "covered by one from before, or by one since".
theorem inner_eq_step (before s : List α) (c : α) :
    inner covers max before (before ++ s) (c, before.any (fun e => covers e c))
      = step covers max (before ++ s) c := by
  -- dropping the edges from before leaves exactly those kept since
  have hdrop : (before ++ s).drop before.length = s := List.drop_left before s
  simp only [inner, step, hdrop, List.any_append]

-- Walking a whole block with precomputed answers is walking it one at a
-- time, from any kept list that begins with the block's starting edges.
theorem fold_inner (before : List α) (block : List α) :
    ∀ s, (block.map (fun c => (c, before.any (fun e => covers e c)))).foldl
        (inner covers max before) (before ++ s)
      = block.foldl (step covers max) (before ++ s) := by
  induction block with
  | nil => intro s; rfl
  | cons c rest ih =>
    intro s
    -- the first candidate's step keeps `before` as the start of the list
    obtain ⟨t, ht⟩ := step_extends covers max (before ++ s) c
    simp only [List.map_cons, List.foldl_cons]
    rw [inner_eq_step, ht, List.append_assoc, ih (s ++ t), ← List.append_assoc, ← ht]

-- Once `max` edges are kept, no candidate changes anything.
theorem fold_full (block : List α) :
    ∀ kept, max ≤ kept.length → block.foldl (step covers max) kept = kept := by
  induction block with
  | nil => intro kept _; rfl
  | cons c rest ih =>
    intro kept h
    simp only [List.foldl_cons, step, h, if_true]
    exact ih kept h

-- One block of the blocked walk is that block walked one at a time.
theorem blockStep_eq (before block : List α) :
    blockStep covers max before block = block.foldl (step covers max) before := by
  unfold blockStep
  split
  · rename_i h
    exact (fold_full covers max block before h).symm
  · -- start the walk from `before ++ []`, which is `before`
    have h := fold_inner covers max before block []
    simp only [List.append_nil] at h
    exact h

-- However the candidates are cut into blocks, the blocked walk keeps exactly
-- the edges the one-at-a-time walk keeps.
theorem blocked_eq_sequential (blocks : List (List α)) :
    blocked covers max blocks = sequential covers max blocks.flatten := by
  unfold blocked sequential
  rw [List.foldl_flatten]
  -- each block's step is that block walked one candidate at a time
  congr 1
  funext before block
  exact blockStep_eq covers max before block

-- The bug the in-block check prevents: a block walk that trusts only the
-- answers from before the block.
def blockStepNoSince (before : List α) (block : List α) : List α :=
  if max ≤ before.length then before
  else block.foldl (fun kept c =>
    if max ≤ kept.length then kept
    else if before.any (fun e => covers e c) then kept
    else kept ++ [c]) before

-- Without it the law fails: two copies of one vector in one block are both
-- kept, though the first covers the second.
theorem no_since_keeps_a_covered_edge :
    [[0, 0]].foldl (blockStepNoSince (fun e c : Nat => e == c) 64) [] = [0, 0] ∧
    sequential (fun e c : Nat => e == c) 64 [0, 0] = [0] := by
  decide

/-! ## The cover test is strict -/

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

-- Copies of the base are all kept, in order, up to `max`.
theorem strict_keeps_every_copy_of_the_base (a max : Nat) :
    ∀ (cs kept : List Cand), (∀ c ∈ cs, c.1 = 0) → kept.length ≤ max →
      cs.foldl (step (coversStrict a) max) kept = kept ++ cs.take (max - kept.length) := by
  intro cs
  induction cs with
  | nil => intro kept _ _; simp
  | cons c rest ih =>
    intro kept hz hlen
    have hc : c.1 = 0 := hz c (List.mem_cons_self ..)
    have hrest : ∀ d ∈ rest, d.1 = 0 := fun d hd => hz d (List.mem_cons_of_mem _ hd)
    by_cases hfull : max ≤ kept.length
    · -- full: nothing more is kept
      have h0 : max - kept.length = 0 := by omega
      simp only [List.foldl_cons, step, hfull, if_true]
      rw [ih kept hrest hlen, h0]
      simp
    · -- room: the copy is not covered, so it joins the list
      have hnone : kept.any (fun e => coversStrict a e c) = false := by
        simp [List.any_eq_false, strict_never_covers_a_copy_of_the_base a _ c hc]
      have hstep : step (coversStrict a) max kept c = kept ++ [c] := by
        simp [step, hfull, hnone]
      obtain ⟨n, hn⟩ : ∃ n, max - kept.length = n + 1 := ⟨max - kept.length - 1, by omega⟩
      simp only [List.foldl_cons, hstep]
      rw [ih (kept ++ [c]) hrest (by simp; omega), hn]
      have : max - (kept ++ [c]).length = n := by simp; omega
      rw [this]
      simp

-- The bug the strict test fixes: with `≤` two copies of the base's vector are
-- one edge, the second covered by the first (`0 ≤ 0`).
theorem loose_drops_a_copy_of_the_base :
    sequential (coversLoose 1) 64 [(0, 7), (0, 7)] = [(0, 7)] := by
  decide

theorem strict_keeps_both_copies_of_the_base :
    sequential (coversStrict 1) 64 [(0, 7), (0, 7)] = [(0, 7), (0, 7)] := by
  decide

-- A copy of another candidate, not of the base, is still covered: the strict
-- test removes only the case where the base itself is a copy.
theorem strict_still_covers_a_copy_of_a_kept_edge :
    sequential (coversStrict 1) 64 [(5, 7), (5, 7)] = [(5, 7)] := by
  decide

end RobustPruneBlocks
