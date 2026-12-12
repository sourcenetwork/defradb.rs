/-!
# A view's query order, with docID as the last sort key

The story. A view with an `order` clause sorts its query's outputs, and the
sorted position of each output becomes its output index, which is part of
each view item's identity and of the key it is served from. Two documents can
tie on every key the user named. If ties were left to whatever order the
engine read the documents in (short ID order, which is local to each node),
two nodes would give the same documents different positions, and so
different view items.

Who acts: the sort in the view's query (`OrderNode`) and the sort of each
parent's children for a nested `order` (`order_children`). What can happen:
documents arrive in any order, and any number of them tie on the user's keys.
What must never happen: two nodes, or two runs, put the same documents in
different positions; or breaking ties changes the order of two documents the
user's keys already tell apart.

The design (#3647, "Output order"): docID is appended as the last sort key.
We model the user's keys as any comparison that is a total preorder (it may
call different documents equal), and docID as a number that identifies the
document. We prove:

* the combined comparison is a strict total order on documents
  (`full_eq_iff`, `full_swap`, `full_lt_trans`, `full_total`);
* it agrees with the user's order wherever the user's keys decide
  (`full_keeps`), so tie-breaking never reorders what was already ordered;
* any two strictly sorted listings of the same documents are the same list
  (`sorted_unique`), so every position is the same on every node;
* without docID, two different listings can both be sorted (`ties_ambiguous`).

The Rust this models. Existing: `crates/engine/query/src/plan/orderby.rs`
(`OrderByNode::compare_docs_static`), and
`crates/engine/query/src/plan/type_join/type_join_many/children.rs`
(`order_children`). Planned: the docID key appended in both for a view's
query (#3647). The model assumes the existing field comparison is a total
preorder, as `compare_values` intends.
-/

namespace ViewOutputOrder

/-! ## The user's order -/

/-- The user's sort keys, as a comparison that may call different documents
    equal but is otherwise a total preorder. -/
structure UserOrder (D : Type) where
  -- Compare two documents by the user's keys.
  cmp : D → D → Ordering
  -- Comparing the other way round gives the mirror result.
  swap : ∀ a b, cmp b a = (cmp a b).swap
  -- "Not after" chains: if `a` is not after `b` and `b` not after `c`, `a` is not after `c`.
  le_trans : ∀ a b c, cmp a b ≠ .gt → cmp b c ≠ .gt → cmp a c ≠ .gt

variable {D : Type}

/-- Comparing the other way round mirrors a known result. -/
theorem cmp_flip (o : UserOrder D) (a b : D) (r : Ordering) (h : o.cmp a b = r) :
    o.cmp b a = r.swap :=
  -- The mirror law, then the known result.
  (o.swap a b).trans (congrArg Ordering.swap h)

/-- Equal in the user's order chains along. -/
theorem eq_trans (o : UserOrder D) (a b c : D)
    (h1 : o.cmp a b = .eq) (h2 : o.cmp b c = .eq) : o.cmp a c = .eq := by
  -- `a` is not after `c`.
  have le1 : o.cmp a c ≠ .gt := o.le_trans a b c (by rw [h1]; decide) (by rw [h2]; decide)
  -- Going back through `b`, `c` is not after `a` either.
  have hb : o.cmp c b = .eq := cmp_flip o b c .eq h2
  have ha : o.cmp b a = .eq := cmp_flip o a b .eq h1
  have le2 : o.cmp c a ≠ .gt := o.le_trans c b a (by rw [hb]; decide) (by rw [ha]; decide)
  -- Read "`c` not after `a`" as "`a` not before `c`".
  have le3 : o.cmp a c ≠ .lt := by
    intro l
    exact le2 (cmp_flip o a c .lt l)
  -- What is left is neither `lt` nor `gt`.
  cases e : o.cmp a c
  · exact absurd e le3
  · rfl
  · exact absurd e le1

/-- Before, then not after, is before. -/
theorem lt_of_lt_le (o : UserOrder D) (a b c : D)
    (h1 : o.cmp a b = .lt) (h2 : o.cmp b c ≠ .gt) : o.cmp a c = .lt := by
  -- `a` is not after `c`.
  have le : o.cmp a c ≠ .gt := o.le_trans a b c (by rw [h1]; decide) h2
  -- Suppose `a` and `c` were equal.
  cases e : o.cmp a c
  · rfl
  · -- Then `c` is not after `a`, so `b` is not after `a`: but `a` is before `b`.
    have ca : o.cmp c a ≠ .gt := by rw [cmp_flip o a c .eq e]; decide
    have ba := o.le_trans b c a h2 ca
    exact absurd (cmp_flip o a b .lt h1) ba
  · exact absurd e le

/-- Not after, then before, is before. -/
theorem lt_of_le_lt (o : UserOrder D) (a b c : D)
    (h1 : o.cmp a b ≠ .gt) (h2 : o.cmp b c = .lt) : o.cmp a c = .lt := by
  -- `a` is not after `c`.
  have le : o.cmp a c ≠ .gt := o.le_trans a b c h1 (by rw [h2]; decide)
  -- Suppose `a` and `c` were equal.
  cases e : o.cmp a c
  · rfl
  · -- Then `c` is not after `a`, so `c` is not after `b`: but `b` is before `c`.
    have ca : o.cmp c a ≠ .gt := by rw [cmp_flip o a c .eq e]; decide
    have cb := o.le_trans c a b ca h1
    exact absurd (cmp_flip o b c .lt h2) cb
  · exact absurd e le

/-- Each document compares equal to itself in the user's order. -/
theorem cmp_refl (o : UserOrder D) (a : D) : o.cmp a a = .eq := by
  -- The result equals its own mirror, and only `eq` does.
  have h := o.swap a a
  cases e : o.cmp a a
  · rw [e] at h; exact absurd h (by decide)
  · rfl
  · rw [e] at h; exact absurd h (by decide)

/-! ## DocID as the last key -/

/-- Compare two docIDs, as numbers. -/
def idCmp (a b : Nat) : Ordering :=
  -- Smaller first; equal docIDs compare equal.
  if a < b then .lt else if a = b then .eq else .gt

/-- The docID comparison says "before" exactly when the first is smaller. -/
theorem idCmp_lt (x y : Nat) : idCmp x y = .lt ↔ x < y := by
  -- Split on how the two numbers compare.
  unfold idCmp
  by_cases h : x < y
  · simp [h]
  · by_cases e : x = y
    · simp [h, e]
    · simp [h, e]

/-- The docID comparison says "equal" exactly when the docIDs are equal. -/
theorem idCmp_eq (x y : Nat) : idCmp x y = .eq ↔ x = y := by
  -- Split on how the two numbers compare.
  unfold idCmp
  by_cases h : x < y
  · have ne : x ≠ y := by omega
    simp [h, ne]
  · by_cases e : x = y
    · simp [h, e]
    · simp [h, e]

/-- Comparing docIDs the other way round mirrors the result. -/
theorem idCmp_swap (x y : Nat) : idCmp y x = (idCmp x y).swap := by
  -- Split on how the two numbers compare.
  unfold idCmp
  by_cases h1 : x < y
  · have h2 : ¬ y < x := by omega
    have h3 : y ≠ x := by omega
    simp [h1, h2, h3, Ordering.swap]
  · by_cases h4 : x = y
    · subst h4
      simp [Ordering.swap]
    · have h5 : y < x := by omega
      have h6 : y ≠ x := by omega
      simp [h1, h4, h5, h6, Ordering.swap]

/-- The view's order: the user's keys, then docID to break a tie. -/
def full (o : UserOrder D) (docId : D → Nat) (a b : D) : Ordering :=
  -- Only a tie on every user key falls through to docID.
  match o.cmp a b with
  | .eq => idCmp (docId a) (docId b)
  | r => r

/-- On a tie of the user's keys, the view's order is the docID order. -/
theorem full_of_eq (o : UserOrder D) (docId : D → Nat) (a b : D)
    (h : o.cmp a b = .eq) : full o docId a b = idCmp (docId a) (docId b) := by
  -- The tie selects the docID branch.
  simp only [full, h]

/-- **Tie-breaking keeps the user's order.** Wherever the user's keys tell two
    documents apart, the view's order says the same. -/
theorem full_keeps (o : UserOrder D) (docId : D → Nat) (a b : D)
    (h : o.cmp a b ≠ .eq) : full o docId a b = o.cmp a b := by
  -- Only a tie falls through to docID.
  unfold full
  cases e : o.cmp a b
  · rfl
  · exact absurd e h
  · rfl

/-- **Equal only to itself.** The view's order calls two documents equal
    exactly when they are the same document. -/
theorem full_eq_iff (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (a b : D) :
    full o docId a b = .eq ↔ a = b := by
  constructor
  · -- Equal in the view's order: the user's keys tie and so do the docIDs.
    intro h
    by_cases e : o.cmp a b = .eq
    · -- The docIDs compare equal, so they are equal, so the documents are.
      rw [full_of_eq o docId a b e, idCmp_eq] at h
      exact inj a b h
    · -- Any other user result is not `eq`.
      rw [full_keeps o docId a b e] at h
      exact absurd h e
  · -- The same document ties on its keys and on its docID.
    intro h
    subst h
    rw [full_of_eq o docId a a (cmp_refl o a), idCmp_eq]

/-- **Mirror.** Comparing the other way round gives the mirror result. -/
theorem full_swap (o : UserOrder D) (docId : D → Nat) (a b : D) :
    full o docId b a = (full o docId a b).swap := by
  -- Split on whether the user's keys tie.
  by_cases e : o.cmp a b = .eq
  · -- A tie both ways: the docIDs decide, and their comparison mirrors.
    have e' : o.cmp b a = .eq := cmp_flip o a b .eq e
    rw [full_of_eq o docId b a e', full_of_eq o docId a b e]
    exact idCmp_swap _ _
  · -- No tie either way: the user's own mirror law.
    have e' : o.cmp b a ≠ .eq := by
      intro h
      apply e
      exact cmp_flip o b a .eq h
    rw [full_keeps o docId b a e', full_keeps o docId a b e]
    exact o.swap a b

/-- **Transitive.** Before, then before, is before. -/
theorem full_lt_trans (o : UserOrder D) (docId : D → Nat) (a b c : D)
    (h1 : full o docId a b = .lt) (h2 : full o docId b c = .lt) :
    full o docId a c = .lt := by
  -- Split on whether the user's keys tie `a` and `b`.
  by_cases e1 : o.cmp a b = .eq
  · -- `a` ties `b` on the keys, and has the smaller docID.
    rw [full_of_eq o docId a b e1, idCmp_lt] at h1
    by_cases e2 : o.cmp b c = .eq
    · -- All three tie on the keys: the docIDs decide, and they rise.
      rw [full_of_eq o docId b c e2, idCmp_lt] at h2
      rw [full_of_eq o docId a c (eq_trans o a b c e1 e2), idCmp_lt]
      omega
    · -- `b` before `c` by the keys: so `a` is too.
      rw [full_keeps o docId b c e2] at h2
      have ac := lt_of_le_lt o a b c (by rw [e1]; decide) h2
      rw [full_keeps o docId a c (by rw [ac]; decide), ac]
  · -- `a` before `b` by the keys; `b` is not after `c` by them.
    rw [full_keeps o docId a b e1] at h1
    have le : o.cmp b c ≠ .gt := by
      -- If `b` were after `c` by the keys, the view's order would say so too.
      intro g
      rw [full_keeps o docId b c (by rw [g]; decide), g] at h2
      exact absurd h2 (by decide)
    have ac := lt_of_lt_le o a b c h1 le
    rw [full_keeps o docId a c (by rw [ac]; decide), ac]

/-- **Total.** Of two different documents, one comes first. -/
theorem full_total (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (a b : D) (ne : a ≠ b) :
    full o docId a b = .lt ∨ full o docId b a = .lt := by
  -- They are not equal in the view's order.
  have h : full o docId a b ≠ .eq := fun h => ne ((full_eq_iff o docId inj a b).mp h)
  -- So the comparison is `lt` or `gt`, and `gt` mirrors to `lt`.
  cases e : full o docId a b
  · exact Or.inl rfl
  · exact absurd e h
  · exact Or.inr ((full_swap o docId a b).trans (congrArg Ordering.swap e))

/-- No document is before itself in the view's order. -/
theorem full_irrefl (o : UserOrder D) (docId : D → Nat) (a : D) :
    full o docId a a ≠ .lt := by
  -- The user's keys tie, and so do the docIDs.
  rw [full_of_eq o docId a a (cmp_refl o a)]
  intro h
  exact Nat.lt_irrefl _ ((idCmp_lt _ _).mp h)

/-! ## Sorted listings are unique -/

/-- A list sorted strictly by the view's order: each document before every later one. -/
abbrev Sorted (o : UserOrder D) (docId : D → Nat) (l : List D) : Prop :=
  -- Every pair in list order is strictly ordered.
  List.Pairwise (fun a b => full o docId a b = .lt) l

/-- **Same documents, same list.** Two strictly sorted listings of the same
    documents are equal, so every document has the same position in both. -/
theorem sorted_unique (o : UserOrder D) (docId : D → Nat) :
    ∀ (l₁ l₂ : List D), Sorted o docId l₁ → Sorted o docId l₂ →
      (∀ x, x ∈ l₁ ↔ x ∈ l₂) → l₁ = l₂
  -- Two empty lists are equal.
  | [], [], _, _, _ => rfl
  -- An empty and a non-empty list cannot hold the same documents.
  | [], y :: _, _, _, same => absurd ((same y).mpr (by simp)) (by simp)
  | x :: _, [], _, _, same => absurd ((same x).mp (by simp)) (by simp)
  -- Two non-empty lists: their first documents are equal, then their tails.
  | x :: xs, y :: ys, s1, s2, same => by
    -- Each sorted list: its head is before everything after it, and its tail is sorted.
    have p1 := List.pairwise_cons.mp s1
    have p2 := List.pairwise_cons.mp s2
    -- `x` is in the second list: it is `y` or after `y`.
    have hx : x = y ∨ full o docId y x = .lt := by
      rcases List.mem_cons.mp ((same x).mp (by simp)) with e | e
      · exact Or.inl e
      · exact Or.inr (p2.1 x e)
    -- `y` is in the first list: it is `x` or after `x`.
    have hy : y = x ∨ full o docId x y = .lt := by
      rcases List.mem_cons.mp ((same y).mpr (by simp)) with e | e
      · exact Or.inl e
      · exact Or.inr (p1.1 y e)
    -- Each after the other would put `x` before itself, so `x = y`.
    have exy : x = y := by
      rcases hx with e | l1
      · exact e
      · rcases hy with e | l2
        · exact e.symm
        · exact absurd (full_lt_trans o docId x y x l2 l1) (full_irrefl o docId x)
    -- The tails hold the same documents: neither holds its list's head.
    have tails : ∀ z, z ∈ xs ↔ z ∈ ys := by
      intro z
      constructor
      · intro hz
        -- `z` comes after `x`, so it is not `x`, so it is in the other tail.
        have lz := p1.1 z hz
        rcases List.mem_cons.mp ((same z).mp (List.mem_cons.mpr (Or.inr hz))) with e | e
        · rw [e, ← exy] at lz
          exact absurd lz (full_irrefl o docId x)
        · exact e
      · intro hz
        -- `z` comes after `y`, so it is not `y`, so it is in the other tail.
        have lz := p2.1 z hz
        rcases List.mem_cons.mp ((same z).mpr (List.mem_cons.mpr (Or.inr hz))) with e | e
        · rw [e, exy] at lz
          exact absurd lz (full_irrefl o docId y)
        · exact e
    -- The heads are equal, and the tails are equal by induction.
    rw [exy, sorted_unique o docId xs ys p1.2 p2.2 tails]

/-! ## Without docID, ties are ambiguous -/

/-- Two documents with no keys at all: every user comparison ties. -/
def tieAll : UserOrder Bool where
  -- Every pair ties.
  cmp := fun _ _ => .eq
  -- A tie mirrors to a tie.
  swap := by intro a b; rfl
  -- Ties never say "after".
  le_trans := by intro _ _ _ _ _; exact fun h => Ordering.noConfusion h

/-- **The guard is needed.** Sorted only by the user's keys (each document
    not after the next), both orders of two tied documents are sorted, so two
    nodes could give them different positions. -/
theorem ties_ambiguous :
    (tieAll.cmp false true ≠ .gt ∧ tieAll.cmp true false ≠ .gt) ∧
    [false, true] ≠ [true, false] := by
  -- Both comparisons tie, and the two lists differ.
  decide

end ViewOutputOrder
