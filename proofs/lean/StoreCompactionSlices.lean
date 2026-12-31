/-!
The story. A node compacts its store a slice of the keyspace at a time, so that
a caller can stop between two slices and no single step holds the engine's
compaction gate for long. The slices are cut from the keys the store holds: a
range of the keyspace that holds too many table bytes is cut in two at a point
between the first and the last key in it (about halfway, as a number), each half
is cut again if it is still too big, and neighbouring slices that are small are
merged into one. What must never happen: a gap, where a key falls in no slice
and is never compacted, or an overlap, where a key is compacted twice.

This file proves it. A slice is a pair of bounds (`none` is the end of the
keyspace on that side). Keys are numbers here, in key order. The cuts are the
points where one slice ends and the next begins; `tile` builds the slices from
the cuts. The theorems say:
  - `tile_exactly_once`: if the cuts ascend, every key at or after the first
    bound is in exactly one slice;
  - `merge_neighbours_exactly_once`: dropping any cuts, which is what merging
    small neighbours does, keeps that;
  - `splice_ascending`: cutting one slice in two, with the new cut strictly
    between its two bounds, keeps the cuts ascending;
  - `halving_ascending`: a cut strictly between the first and the last key of
    a range, which is where the plan puts it, is a cut that ascends.

Rust owner: crates/engine/storage/src/backends/regolith/compaction/slices.rs
`plan`, `split` and `cut_between`; compaction/mod.rs
RegolithStore::compact_in_slices.

A note on keys. Real keys are byte strings in lexicographic order, and a cut
falls between two byte strings. Here keys are whole numbers in order, and a
cut is a number, as the average of two keys read as fractions in base 256
is. The Rust tests (`keys_that_are_prefixes_of_each_other_belong_to_a_slice`,
`one_big_family_under_a_long_common_prefix_is_cut_inside_it`,
`a_cut_is_strictly_between_the_keys_it_parts`) check the cases that the numbers
hide: a key equal to a prefix of another, and keys that share tens of bytes.
-/
namespace StoreCompactionSlices

-- A slice `[start, stop)`; `none` stands for the beginning or the end of the
-- keyspace. This is the Rust `Slice`.
structure Slice where
  -- where the slice begins; `none` means the beginning of the keyspace
  start : Option Nat
  -- where the slice ends (not included); `none` means the end of the keyspace
  stop : Option Nat

-- Whether key `k` is in the slice: at or after its start, before its stop.
def Slice.holds (s : Slice) (k : Nat) : Bool :=
  -- the start test: no start means every key passes, else the key is at least it
  (match s.start with
    | none => true
    | some a => decide (a ≤ k)) &&
  -- the stop test: no stop means every key passes, else the key is below it
  (match s.stop with
    | none => true
    | some b => decide (k < b))

-- How many of the slices hold key `k`.
def count (k : Nat) (slices : List Slice) : Nat :=
  -- keep the slices that hold `k`, and count them
  (slices.filter (fun s => s.holds k)).length

-- The slices the cuts make, from a first bound: each cut ends one slice and
-- starts the next, and the last slice runs to the end of the keyspace.
def tile : Option Nat → List Nat → List Slice
  -- no cuts left: one last slice from the bound to the end of the keyspace
  | s, [] => [⟨s, none⟩]
  -- a cut `c`: a slice from the bound up to `c`, then the tiling that starts at `c`
  | s, c :: cs => ⟨s, some c⟩ :: tile (some c) cs

-- The cuts ascend: each is past the first bound and past the cuts before it.
def Ascending (s : Option Nat) (cs : List Nat) : Prop :=
  -- every cut is past the first bound, if there is one
  (∀ a, s = some a → ∀ c ∈ cs, a < c) ∧
  -- and each cut is below every cut after it
  cs.Pairwise (· < ·)

-- A key at or after the first bound.
def AtOrAfter (s : Option Nat) (k : Nat) : Prop := ∀ a, s = some a → a ≤ k

-- Counting over a list of slices is counting the head, then the rest.
theorem count_cons (k : Nat) (x : Slice) (xs : List Slice) :
    count k (x :: xs) = (if x.holds k = true then 1 else 0) + count k xs := by
  -- open the definition of `count`
  unfold count
  -- the filter of a list that starts with `x` looks at `x` first
  rw [List.filter_cons]
  -- either `x` holds `k` or it does not; arithmetic finishes each case
  by_cases h : x.holds k = true <;> simp [h] <;> omega

-- The cuts after the first one still ascend from that cut.
theorem ascending_tail (s : Option Nat) (c : Nat) (cs : List Nat)
    (h : Ascending s (c :: cs)) : Ascending (some c) cs := by
  -- split "`c` is below the rest, and the rest ascend" out of the pairwise fact
  have hpair := List.pairwise_cons.mp h.2
  -- the tail ascends from `c`: first that each of its cuts is past `c`
  refine ⟨?_, hpair.2⟩
  -- take the bound `a` (which is `c`) and a cut `e` of the tail
  intro a ha e he
  -- the bound is `c`
  cases ha
  -- `c` is below every later cut, by the pairwise fact
  exact hpair.1 e he

-- A key before the first bound is in no slice of the tiling from it.
theorem count_before_start (c : Nat) (cs : List Nat) (k : Nat) (hk : k < c)
    (h : Ascending (some c) cs) : count k (tile (some c) cs) = 0 := by
  -- by induction on the cuts, for every first bound `c`
  induction cs generalizing c with
  -- no cuts: the one slice starts at `c`, past the key
  | nil =>
    -- the tiling is one slice, counted by its head
    rw [tile, count_cons]
    -- that slice does not hold `k`: it starts at `c` and `k < c`
    have : (⟨some c, none⟩ : Slice).holds k = false := by
      simp [Slice.holds]; omega
    -- so the count is zero
    simp [this, count]
  -- a next cut `d`: the first slice is `[c, d)`, and the rest start at `d`
  | cons d ds ih =>
    -- the cut `d` is past `c`
    have hcd : c < d := h.1 c rfl d (by simp)
    -- the tiling is its first slice, counted by its head
    rw [tile, count_cons]
    -- the first slice `[c, d)` does not hold `k`, since `k < c`
    have : (⟨some c, some d⟩ : Slice).holds k = false := by
      simp [Slice.holds]; omega
    -- and the rest of the tiling starts at `d > k`, so it holds no `k` either
    simp [this, ih d (by omega) (ascending_tail _ d ds h)]

-- With ascending cuts, every key at or after the first bound is in exactly
-- one slice: no gap and no overlap.
theorem tile_exactly_once (s : Option Nat) (cs : List Nat) (k : Nat)
    (h : Ascending s cs) (hk : AtOrAfter s k) : count k (tile s cs) = 1 := by
  -- by induction on the cuts, for every first bound `s`
  induction cs generalizing s with
  -- no cuts: the one slice runs from `s` to the end and holds `k`
  | nil =>
    -- the tiling is one slice, counted by its head
    rw [tile, count_cons]
    -- that slice holds `k`: `k` is at or after `s`, and there is no stop
    have : (⟨s, none⟩ : Slice).holds k = true := by
      cases s with
      -- no start: nothing to pass
      | none => simp [Slice.holds]
      -- a start `a`: the key is at or after it, by assumption
      | some a => simp [Slice.holds]; exact hk a rfl
    -- one slice holds it, and the empty rest holds nothing
    simp [this, count]
  -- a first cut `c`: the first slice is `[s, c)`, and the rest start at `c`
  | cons c cs ih =>
    -- the cuts after `c` ascend from `c`
    have hnext := ascending_tail s c cs h
    -- count the first slice, then the rest
    rw [tile, count_cons]
    -- is the key below the cut `c`, or not?
    by_cases hc : k < c
    -- below: the first slice holds it, and no later slice does
    · have hhold : (⟨s, some c⟩ : Slice).holds k = true := by
        cases s with
        -- no start: only the stop matters, and `k < c`
        | none => simp [Slice.holds]; exact hc
        -- a start `a`: the key is past it and below `c`
        | some a => simp [Slice.holds]; exact ⟨hk a rfl, hc⟩
      -- one for the first slice, zero for the rest
      simp [hhold, count_before_start c cs k hc hnext]
    -- at or past the cut: the first slice does not hold it, and the rest hold it once
    · have hno : (⟨s, some c⟩ : Slice).holds k = false := by
        cases s with
        -- no start: the stop `c` is not above the key
        | none => simp [Slice.holds]; omega
        -- a start: the stop `c` is not above the key
        | some a => simp [Slice.holds]; omega
      -- zero for the first slice, and the induction hypothesis for the rest
      simp [hno, ih (some c) hnext (by intro a ha; cases ha; omega)]

-- Merging small neighbours drops cuts, and what is left still ascends.
theorem ascending_of_sublist (s : Option Nat) (cs cs' : List Nat)
    (h : Ascending s cs) (sub : cs'.Sublist cs) : Ascending s cs' :=
  -- each kept cut was a cut before, so it is past the bound; and a sublist of an ascending list ascends
  ⟨fun a ha c hc => h.1 a ha c (sub.subset hc), h.2.sublist sub⟩

-- So any merging of neighbours still covers every key exactly once.
theorem merge_neighbours_exactly_once (s : Option Nat) (cs cs' : List Nat) (k : Nat)
    (h : Ascending s cs) (sub : cs'.Sublist cs) (hk : AtOrAfter s k) :
    count k (tile s cs') = 1 :=
  -- the kept cuts ascend, so the tiling theorem applies to them
  tile_exactly_once s cs' k (ascending_of_sublist s cs cs' h sub) hk

-- Cutting one slice in two puts new cuts between two old ones:
-- everything before the block is below it, everything after is above it, and
-- the block ascends. The cuts still ascend.
theorem splice_ascending (pre block post : List Nat)
    (hblock : block.Pairwise (· < ·))
    (hpre : ∀ x ∈ pre, ∀ y ∈ block, x < y)
    (hpost : ∀ y ∈ block, ∀ z ∈ post, y < z)
    (h : (pre ++ post).Pairwise (· < ·)) :
    (pre ++ block ++ post).Pairwise (· < ·) := by
  -- the old cuts ascend: each half does, and every `pre` cut is below every `post` cut
  have hpp := List.pairwise_append.mp h
  -- regroup as `pre ++ (block ++ post)` and ask the same of each part
  rw [List.append_assoc, List.pairwise_append]
  -- three things to show: `pre` ascends, `block ++ post` ascends, and `pre` is below both
  refine ⟨hpp.1, ?_, ?_⟩
  -- `block ++ post` ascends: the block does, `post` does, and the block is below `post`
  · rw [List.pairwise_append]
    exact ⟨hblock, hpp.2.1, hpost⟩
  -- every `pre` cut is below every cut of `block ++ post`
  · intro x hx y hy
    -- a cut of `block ++ post` is in the block or in `post`
    rcases List.mem_append.mp hy with hy | hy
    -- in the block: `pre` is below the block, by assumption
    · exact hpre x hx y hy
    -- in `post`: `pre` was below `post` already
    · exact hpp.2.2 x hx y hy

-- A cut strictly between the first and the last key of a range, with the
-- range starting at or before the first key: a single cut ascends from the
-- range's start, and lies below the range's last key.
theorem halving_ascending (start first cut last : Nat)
    (hstart : start ≤ first) (hfirst : first < cut) (hlast : cut ≤ last) :
    Ascending (some start) [cut] ∧ cut ≤ last := by
  -- the cut is past the start, since the start is at or before the first key
  refine ⟨⟨?_, ?_⟩, hlast⟩
  -- every cut of the list (there is one) is past the start
  · intro a ha c hc
    -- the bound is `start`
    cases ha
    -- the only cut is `cut`
    simp at hc
    subst hc
    -- `start ≤ first < cut`
    omega
  -- a list of one cut ascends
  · simp

end StoreCompactionSlices
