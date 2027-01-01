import ViewBytes
import ViewUvarint
import ViewCid
import ViewStateKeys

/-
# ViewTreeEntry: the view-level tree's keys, and why its order is the output order

The story, in plain words. A node serves a view from its position keys: one per (grouping
ID, output index), holding the CID of the view item there, or, at the reserved index
`0xFFFFFFFF`, the header CID of a group's empty version. For a pull it turns each position
key into an entry of the view-level prolly tree: the key is the 32-byte grouping ID followed
by the output index as 4 big-endian bytes (36 bytes), the value the CID's binary bytes.

Who acts: the responder, which builds the tree from its position keys (in memory per pull,
or kept and edited), and the puller, which walks the sub-trees whose hashes differ. What
can happen: two nodes reach the same positions through different writes, in different
orders. What must never happen:
- two positions get the same tree key (one entry would hide another);
- the tree orders entries differently from the output order (grouping ID bytes, then index),
  so a walk or a page boundary would not follow the order a group's items are served in;
- two nodes with the same positions build different leaf levels, and so different roots;
- the entry count differs from the number of position keys, the reserved entries included.

The proofs:
- `treeKey_length`: every key is 36 bytes;
- `treeKey_inj`: the mapping is injective; `item_ne_empty`: no item's key is a reserved
  empty-group key;
- `treeKey_order`: comparing two keys bytewise is comparing grouping IDs, then indexes as
  numbers (`be_order`); `empty_sorts_last`: the reserved entry comes after every item of its
  group;
- `entries_keys_nodup`, `entry_count`: distinct positions give distinct keys, one entry each;
- `level_fixed_by_entries`, `same_positions_same_root`: a sorted entry list is fixed by the
  entries it holds, so whatever builds the root from the sorted leaf level (ProllyTree's
  `build`, whose own history independence is `ProllyTree.build_same_entries`) gives the same
  root on both nodes;
- RED witness `red_little_endian_misorders`: an index written little-endian puts output 256
  before output 1.

Rust this stands for:
- `crates/foundation/prolly/src/tree.rs` `Tree` and `crates/foundation/prolly/src/node.rs`
  `Node::encode`: the tree and its byte keys, compared bytewise;
- `crates/foundation/prolly/src/diff.rs` `diff`: the walk that relies on key order;
- `crates/database/views/src/tree/tree_key.rs` `tree_key` (the 36-byte key) and
  `crates/engine/storage/src/keys/view/position.rs` `ViewPositionKey::EMPTY_GROUP_INDEX`;
- `crates/database/views/src/tree/from_positions.rs` `build_in_memory`, and `compared_tree`,
  which reads no position when the kept root is the peer's (`same_positions_same_root`): the
  tree built from the sorted position keys, in memory per pull or kept;
- `crates/database/views/src/tree/edits.rs` `TreeEdits::apply`: the kept tree edited by the
  position puts and deletes `crates/database/views/src/single/winner.rs` `serve_winner` makes,
  which also moves the `h/vn/` entry count by the keys it adds and removes.
-/
namespace ViewTreeEntry

open ViewBytes ViewUvarint ViewCid ViewStateKeys

-- The reserved output index of a group with no output.
def emptyIndex : Nat := 4294967295

-- An output index must fit 4 bytes: below 2^32.
def indexBound : Nat := 4294967296

-- 2^32 is 256^4, the numbers 4 bytes can hold.
theorem indexBound_eq : indexBound = 256 ^ 4 := rfl

-- A position's tree key: the grouping ID's 32 bytes, then the index as 4 big-endian bytes.
def treeKey (g : Gid) (i : Nat) : Bytes := g.val ++ be 4 i

-- Every tree key is 36 bytes.
theorem treeKey_length (g : Gid) (i : Nat) : (treeKey g i).length = 36 := by
  -- 32 bytes of grouping ID and 4 of index.
  simp [treeKey, g.property, be_length]

-- Two different positions never share a tree key.
theorem treeKey_inj {g g' : Gid} {i j : Nat} (hi : i < indexBound) (hj : j < indexBound)
    (h : treeKey g i = treeKey g' j) : g = g' ∧ i = j := by
  -- The grouping ID is fixed-size, so equal keys split into equal IDs and equal index bytes.
  have hc := (readFixed_reads 32).cancel (a := g) (b := g') h
  -- The IDs are equal.
  refine ⟨hc.1, ?_⟩
  -- Read each index back from its bytes.
  rw [← unbe_be 4 i hi, ← unbe_be 4 j hj, hc.2]

-- No item's key is the reserved empty-group key, in any group.
theorem item_ne_empty {g g' : Gid} {i : Nat} (hi : i < emptyIndex) :
    treeKey g i ≠ treeKey g' emptyIndex := by
  -- Suppose they were equal.
  intro h
  -- Then the indexes would be equal, but `i` is below the reserved index.
  have := (treeKey_inj (by unfold indexBound; unfold emptyIndex at hi; omega) (by decide) h).2
  -- A number below the reserved index is not the reserved index.
  omega

/-! ## Byte order of keys -/

-- Comparing two rows that start with equal-length pieces: if the pieces are equal, the rest
-- decides; otherwise the pieces do.
theorem lexLe_append_eqlen : ∀ (a b s t : Bytes), a.length = b.length →
    lexLe (a ++ s) (b ++ t) = if a = b then lexLe s t else lexLe a b
  -- Both pieces empty: the rest decides.
  | [], [], s, t, _ => by simp
  -- Different lengths cannot happen.
  | [], _ :: _, _, _, h => by simp at h
  -- Different lengths cannot happen.
  | _ :: _, [], _, _, h => by simp at h
  -- Both pieces have a first byte.
  | x :: a, y :: b, s, t, h => by
    -- The rest of the pieces have equal lengths too.
    have hl : a.length = b.length := by simpa using h
    -- What holds for the rest of the pieces.
    have ih := lexLe_append_eqlen a b s t hl
    -- Unfold one comparison step on both sides.
    simp only [List.cons_append, lexLe]
    -- Are the first bytes equal?
    by_cases hxy : x = y
    -- Equal first bytes: the rest of the pieces decides.
    · subst hxy
      -- Are the rest of the pieces equal?
      by_cases hab : a = b
      -- Equal pieces: the rows after them decide.
      · subst hab
        -- Simplify with what the rest gives.
        simp [ih]
      -- Different pieces: the pieces decide.
      · simp [hab, ih]
    -- Different first bytes: they decide, on both sides.
    · have hne : ¬ (x :: a = y :: b) := fun e => hxy (List.cons.inj e).1
      -- Simplify with both facts.
      simp [hxy, hne]

-- One byte against one byte: the smaller or equal one comes first.
theorem lexLe_single (a b : Nat) : lexLe [a] [b] = decide (a ≤ b) := by
  -- One comparison step, then two empty rows.
  unfold lexLe
  -- Two empty rows compare equal.
  rw [show lexLe [] [] = true from rfl]
  -- Whether `a` is at most `b`.
  by_cases h : a ≤ b
  -- It is: either smaller or equal.
  · rw [decide_eq_true h]
    -- Smaller or not.
    by_cases h2 : a < b
    -- Smaller: the first byte decides.
    · rw [decide_eq_true h2]; rfl
    -- Not smaller, so equal: the empty rest decides.
    · have he : a = b := by omega
      -- Both tests come out as computed.
      rw [decide_eq_false h2, decide_eq_true he]; rfl
  -- It is not: neither smaller nor equal.
  · rw [decide_eq_false h, decide_eq_false (by omega : ¬ a < b), decide_eq_false (by omega : ¬ a = b)]; rfl

-- Big-endian bytes of one width compare as the numbers do.
theorem be_order : ∀ (n v w : Nat), v < 256 ^ n → w < 256 ^ n →
    lexLe (be n v) (be n w) = decide (v ≤ w)
  -- No bytes: both numbers are zero.
  | 0, v, w, hv, hw => by
    -- `256 ^ 0` is one.
    simp only [Nat.pow_zero] at hv hw
    -- So both are zero, and zero is at most zero.
    have h1 : v = 0 := by omega
    -- The same for `w`.
    have h2 : w = 0 := by omega
    -- Two empty rows compare equal.
    subst h1; subst h2; rfl
  -- One more byte: the higher bytes, then the lowest byte.
  | n + 1, v, w, hv, hw => by
    -- The higher parts fit `n` bytes.
    have hv' : v / 256 < 256 ^ n := by rw [Nat.pow_succ] at hv; omega
    -- The same for `w`.
    have hw' : w / 256 < 256 ^ n := by rw [Nat.pow_succ] at hw; omega
    -- Split each row into its higher bytes and its lowest byte.
    simp only [be]
    -- The higher bytes have equal lengths, so compare them first.
    rw [lexLe_append_eqlen _ _ _ _ (by rw [be_length, be_length])]
    -- Are the higher bytes equal?
    by_cases hq : be n (v / 256) = be n (w / 256)
    -- Equal higher bytes: equal higher parts, and the lowest bytes decide.
    · have hq' : v / 256 = w / 256 := by
        -- Read each higher part back from its bytes.
        rw [← unbe_be n _ hv', ← unbe_be n _ hw', hq]
      -- Take the first branch and compare the lowest bytes.
      rw [if_pos hq]
      -- One lowest byte against the other.
      rw [lexLe_single]
      -- The numbers share their higher part, so their lowest bytes order them.
      by_cases h : v ≤ w
      -- `v` is at most `w`: so is its lowest byte.
      · rw [decide_eq_true h, decide_eq_true (by omega)]
      -- `v` is above `w`: so is its lowest byte.
      · rw [decide_eq_false h, decide_eq_false (by omega)]
    -- Different higher bytes: they order the numbers.
    · have hq' : v / 256 ≠ w / 256 := fun e => hq (by rw [e])
      -- Take the second branch and use the shorter width.
      rw [if_neg hq, be_order n _ _ hv' hw']
      -- Different higher parts order the numbers as they do.
      by_cases h : v ≤ w
      -- `v` is at most `w`: so is its higher part.
      · rw [decide_eq_true h, decide_eq_true (by omega)]
      -- `v` is above `w`: so is its higher part, the parts being different.
      · rw [decide_eq_false h, decide_eq_false (by omega)]

-- Tree keys compare by grouping ID first, then by output index as a number: the output order.
theorem treeKey_order (g g' : Gid) {i j : Nat} (hi : i < indexBound) (hj : j < indexBound) :
    lexLe (treeKey g i) (treeKey g' j) = if g = g' then decide (i ≤ j) else lexLe g.val g'.val := by
  -- The grouping IDs are both 32 bytes, so compare them first.
  unfold treeKey
  -- Use the equal-length split.
  rw [lexLe_append_eqlen _ _ _ _ (by rw [g.property, g'.property])]
  -- Same group or not.
  by_cases h : g = g'
  -- Same group: the indexes decide, as numbers.
  · subst h
    -- Both sides take their first branch: the index comparison, as numbers.
    rw [if_pos rfl, if_pos rfl, be_order 4 i j hi hj]
  -- Different groups: the grouping IDs decide.
  · have hv : g.val ≠ g'.val := fun e => h (Subtype.ext e)
    -- Both sides take their second branch: the grouping ID comparison.
    rw [if_neg hv, if_neg h]

-- The reserved empty-group entry comes after every item of its group.
theorem empty_sorts_last (g : Gid) {i : Nat} (hi : i < indexBound) :
    lexLe (treeKey g i) (treeKey g emptyIndex) = true := by
  -- Same group: compare the indexes.
  rw [treeKey_order g g hi (by decide), if_pos rfl]
  -- Every index fits below 2^32, so it is at most the largest one.
  unfold indexBound at hi; unfold emptyIndex
  -- In plain logic.
  simp only [decide_eq_true_eq]
  -- Arithmetic.
  omega

/-! ## Entries, their count, and the leaf level -/

-- A position key: grouping ID, output index, and the CID it holds.
abbrev Position := Gid × Nat × CidBin

-- The tree entry of a position: its tree key, then the CID's binary bytes.
def toEntry (p : Position) : Bytes × Bytes := (treeKey p.1 p.2.1, p.2.2.bytes)

-- One entry per position key, the reserved ones included: the count `h/vn/` keeps.
theorem entry_count (ps : List Position) : (ps.map toEntry).length = ps.length :=
  -- Mapping keeps the length.
  List.length_map _ _

-- A map that is injective on a list's members keeps the list free of repeats.
theorem nodup_map_on {α β : Type} (f : α → β) :
    ∀ (l : List α), (∀ x ∈ l, ∀ y ∈ l, f x = f y → x = y) → l.Nodup → (l.map f).Nodup
  -- No members: nothing repeats.
  | [], _, _ => List.nodup_nil
  -- A first member, then the rest.
  | a :: l, hf, hn => by
    -- The first is not among the rest, and the rest has no repeats.
    rw [List.nodup_cons] at hn
    -- The same two facts are needed after mapping.
    rw [List.map_cons, List.nodup_cons]
    -- The mapped rest has no repeats, by the same argument on the rest.
    refine ⟨?_, nodup_map_on f l (fun x hx y hy => hf x (by simp [hx]) y (by simp [hy])) hn.2⟩
    -- Suppose the first's image were among the rest's images.
    intro hm
    -- Then some member of the rest has the same image.
    obtain ⟨b, hb, hfb⟩ := List.mem_map.1 hm
    -- Same image means same member, by injectivity.
    have hba := hf b (by simp [hb]) a (by simp) hfb
    -- So the first would be among the rest, and it is not.
    subst hba; exact hn.1 hb

-- Positions with distinct (grouping ID, index), each index fitting 4 bytes, give distinct keys.
theorem entries_keys_nodup (ps : List Position) (hfit : ∀ p ∈ ps, p.2.1 < indexBound)
    (hn : (ps.map (fun p => (p.1, p.2.1))).Nodup) :
    ((ps.map toEntry).map Prod.fst).Nodup := by
  -- The keys are the tree keys of the (grouping ID, index) pairs.
  have e : (ps.map toEntry).map Prod.fst =
      (ps.map (fun p => (p.1, p.2.1))).map (fun q => treeKey q.1 q.2) := by
    -- Fuse the maps on both sides; they agree position by position.
    simp only [List.map_map]; rfl
  -- Rewrite, and show the tree key is injective on these pairs.
  rw [e]
  -- A map that is injective on the list's members keeps it free of repeats.
  apply nodup_map_on _ _ ?_ hn
  -- Take two pairs from the list with the same key.
  intro x hx y hy hxy
  -- Each pair comes from a position, whose index fits.
  obtain ⟨p, hp, rfl⟩ := List.mem_map.1 hx
  -- The same for the second.
  obtain ⟨q, hq, rfl⟩ := List.mem_map.1 hy
  -- The key is injective, so the pairs are equal.
  have := treeKey_inj (hfit p hp) (hfit q hq) hxy
  -- Equal halves, equal pairs.
  exact Prod.ext this.1 this.2

-- One key comes strictly before another: no later, and different.
def keyLt (a b : Bytes) : Prop := lexLe a b = true ∧ a ≠ b

-- A leaf level is sorted: each entry's key strictly before every later entry's key.
def Sorted (xs : List (Bytes × Bytes)) : Prop := xs.Pairwise (fun x y => keyLt x.1 y.1)

-- Two lists, each sorted by a strict order, that hold the same elements are the same list.
theorem eq_of_pairwise_same_mem {β : Type} (lt : β → β → Prop) (hirr : ∀ a, ¬ lt a a)
    (hasym : ∀ a b, lt a b → ¬ lt b a) :
    ∀ (xs ys : List β), xs.Pairwise lt → ys.Pairwise lt → (∀ e, e ∈ xs ↔ e ∈ ys) → xs = ys
  -- Both empty.
  | [], [], _, _, _ => rfl
  -- One empty, the other not: the other's first element is missing from the empty one.
  | [], y :: _, _, _, h => absurd ((h y).2 (by simp)) (by simp)
  -- The same, the other way round.
  | x :: _, [], _, _, h => absurd ((h x).1 (by simp)) (by simp)
  -- Both have a first element.
  | x :: t, y :: u, hx, hy, h => by
    -- Each first element comes before the rest of its list.
    rw [List.pairwise_cons] at hx hy
    -- The first elements are the same: each is the smallest of what both hold.
    have hxy : x = y := by
      -- `x` is in the second list: it is `y` or later.
      rcases List.mem_cons.1 ((h x).1 (by simp)) with h1 | h1
      -- It is `y`.
      · exact h1
      -- `y` is in the first list: it is `x` or later.
      rcases List.mem_cons.1 ((h y).2 (by simp)) with h2 | h2
      -- It is `x`.
      · exact h2.symm
      -- Each would come before the other, which a strict order forbids.
      exact absurd (hy.1 x h1) (hasym _ _ (hx.1 y h2))
    -- Replace `y` by `x`.
    subst hxy
    -- The first elements match; compare the rests.
    congr 1
    -- The rests are sorted and hold the same elements.
    apply eq_of_pairwise_same_mem lt hirr hasym t u hx.2 hy.2
    -- Element by element.
    intro e
    -- Show each direction.
    constructor
    -- In the first rest: in the second list, and not its first element.
    · intro he
      -- It is `x`, or in the second rest.
      rcases List.mem_cons.1 ((h e).1 (List.mem_cons_of_mem _ he)) with h1 | h1
      -- It cannot be `x`: `x` comes strictly before it.
      · subst h1; exact absurd (hx.1 _ he) (hirr _)
      -- It is in the second rest.
      · exact h1
    -- In the second rest: in the first list, and not its first element.
    · intro he
      -- It is `x`, or in the first rest.
      rcases List.mem_cons.1 ((h e).2 (List.mem_cons_of_mem _ he)) with h1 | h1
      -- It cannot be `x`: `x` comes strictly before it.
      · subst h1; exact absurd (hy.1 _ he) (hirr _)
      -- It is in the first rest.
      · exact h1

-- A sorted leaf level is fixed by the entries it holds.
theorem level_fixed_by_entries (xs ys : List (Bytes × Bytes)) (hx : Sorted xs) (hy : Sorted ys)
    (h : ∀ e, e ∈ xs ↔ e ∈ ys) : xs = ys :=
  -- Key order is a strict order: never before itself, never both ways.
  eq_of_pairwise_same_mem _ (fun _ ha => ha.2 rfl)
    (fun _ _ hab hba => hab.2 (lexLe_antisymm _ _ hab.1 hba.1)) xs ys hx hy h

-- Two nodes whose sorted leaf levels hold the same entries get the same root, for any root
-- computed from the sorted leaf level (ProllyTree's `build`, through its own byte keys).
theorem same_positions_same_root {R : Type} (root : List (Bytes × Bytes) → R)
    (xs ys : List (Bytes × Bytes)) (hx : Sorted xs) (hy : Sorted ys)
    (h : ∀ e, e ∈ xs ↔ e ∈ ys) : root xs = root ys := by
  -- The levels are the same list.
  rw [level_fixed_by_entries xs ys hx hy h]

/-! ## RED: the index written little-endian -/

-- RED: a tree key with the index's bytes reversed (little-endian) puts output 256 before
-- output 1 in the same group, so the tree's order is no longer the output order.
theorem red_little_endian_misorders (g : Gid) :
    lexLe (g.val ++ (be 4 256).reverse) (g.val ++ (be 4 1).reverse) = true := by
  -- Same grouping ID: the index bytes decide.
  rw [lexLe_append_eqlen _ _ _ _ rfl, if_pos rfl]
  -- [0, 1, 0, 0] comes before [1, 0, 0, 0].
  decide

end ViewTreeEntry
