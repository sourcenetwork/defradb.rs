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
different positions; breaking ties changes the order of two documents the
user's keys already tell apart; a `limit` keeps different documents on two
nodes, because a scan stopped at the limit before the ties were broken; or a
lens reads the documents in some other order, which loses the user's.

The design (#3647, "Output order"): docID is appended as the last sort key,
a limit applies only to documents already in that full order, and a lens reads
the result in that order.
We model the user's keys as any comparison that is a total preorder (it may
call different documents equal), and docID as a number that identifies the
document. We prove:

* the combined comparison is a strict total order on documents
  (`full_eq_iff`, `full_swap`, `full_lt_trans`, `full_total`);
* it agrees with the user's order wherever the user's keys decide
  (`full_keeps`), so tie-breaking never reorders what was already ordered;
* any two strictly sorted listings of the same documents are the same list
  (`sorted_unique`), so every position is the same on every node;
* without docID, two different listings can both be sorted (`ties_ambiguous`);
* sorting all the documents and then applying a `limit` and `offset` keeps the
  same documents on every node, whatever order each read them in
  (`page_after_sort`);
* a scan that already delivers the full order may stop at the limit
  (`stop_early_in_full_order`);
* applying the limit first, then sorting, can keep different documents on two
  nodes (`limit_first_differs`);
* a lens fed the sorted, limited documents gives the same output on every node,
  whatever it computes, as long as it is deterministic (`lens_same_output`);
* feeding the lens in plain docID order instead loses the user's order
  (`docid_feed_loses_order`);
* a Single view needs no order at all: its lens handles each document
  on its own, so each document's outputs, in their order, are the same
  whatever order the documents are read in (`single_any_order`);
* that needs the Single scope: a lens that keeps only the first document it
  reads gives a document different outputs in different read orders
  (`red_stateful_lens_needs_order`);
* every related list is found, so it is ordered, however its field names the
  type it lists (`every_related_list_is_found`): looking the name up as a
  collection ID alone misses a list of the same type, and one of a type
  defined in the same set (`red_lookup_by_id_misses_self_references`).

With no user keys at all (`tieAll`), the full order is plain docID order, so
these also cover a nested `limit` with no `order`.

The Rust this models. Existing: `crates/engine/query/src/plan/orderby.rs`
(`OrderByNode::compare_docs_static`), and
`crates/engine/query/src/plan/type_join/type_join_many/children.rs`
(`order_children`, and `scan_children_of`, which today can stop at the limit
before `order_children` runs). For a view's query,
`crates/engine/query/src/planner/view_source.rs` (`Planner::view_source_select`,
`break_ties`) appends the docID key to the top-level order, to each related
list's order and to each relation aggregate target's order, or orders by docID
alone where there is no order, so both sorts compare the full order. A list's
type is found as the join that reads it finds it (`Planner::related`, through
`resolve_relation_target_collection` in
`crates/engine/query/src/planner/joins/child_plan.rs`). It
leaves the top level of a view as the query has it when the view is `OnDemand`,
its query is not All scope and its lens is Single
(`crates/engine/query/src/runner/view_order.rs`, `view_orders`), whether or not
another view reads it. A view that reads another view sorts by row key in place
of docID (`ViewRowOrder.lean`). A "document" of `single_any_order` is then one root
document with its related documents, whose nested lists are still sorted. A
build runs its view as `OnDemand`: a stored Single view's is unordered too, and
one that stores numbered rows asks for the order (`with_ordered_view`). The
Single build groups the outputs by source document
(`crates/database/views/src/single/sources.rs`, `source_groups`); a direct
query returns them as they come, each document's together. A scan
stops at a limit only when its index delivers that full order: an index
orders a list only when it covers every sort key
(`crates/engine/query/src/planner/index_selection/conditions.rs`,
`can_be_ordered_by_index`), and none of the user's indexes covers the docID
key after them. A nested `limit` and `offset`, and an aggregate target's, are
applied to the sorted list (`page`) by
`crates/engine/query/src/plan/view_rows.rs` (`ViewRowsNode`), through the
query runner's `apply_relation_limits` and `compute_relation_aggregates`.
Because no scan of one parent's children could stop early, a view reads a
related list's children once for all its parents (`Select::read_once`, set by
`view_source_select` and read by
`crates/engine/query/src/planner/joins/join_many.rs`); `page` then cuts the
same sorted list as a scan for each parent would give.
`crates/engine/query/src/plan/lens_node.rs`
(`LensNode`) already reads its source plan's documents in the order that plan
gives them. The model assumes the existing field comparison is a total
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

/-! ## Limits come after the order -/

/-- The page a `limit` and an `offset` keep of a list. -/
def page (offset limit : Nat) (l : List D) : List D :=
  -- Skip the first `offset` documents, then keep at most `limit`.
  (l.drop offset).take limit

/-- Put one document into its place in a sorted list. -/
def insert (o : UserOrder D) (docId : D → Nat) (x : D) : List D → List D
  -- Into an empty list: it is the whole list.
  | [] => [x]
  -- Before the first document it precedes; otherwise further along.
  | y :: ys => if full o docId x y = .lt then x :: y :: ys else y :: insert o docId x ys

/-- Sort documents by the view's order, one insertion at a time. -/
def sort (o : UserOrder D) (docId : D → Nat) : List D → List D
  -- Nothing to sort.
  | [] => []
  -- Sort the rest, then put the first document into its place.
  | x :: xs => insert o docId x (sort o docId xs)

/-- Inserting a document adds it and nothing else. -/
theorem mem_insert (o : UserOrder D) (docId : D → Nat) (x z : D) :
    ∀ l, z ∈ insert o docId x l ↔ z = x ∨ z ∈ l
  -- Into an empty list, only `x` is there.
  | [] => by simp [insert]
  | y :: ys => by
    -- Split on whether `x` goes in front of `y`.
    unfold insert
    split
    · simp
    · -- `x` goes into the tail, where the claim holds by induction.
      rw [List.mem_cons, mem_insert o docId x z ys, List.mem_cons]
      constructor
      · rintro (h | h | h)
        · exact Or.inr (Or.inl h)
        · exact Or.inl h
        · exact Or.inr (Or.inr h)
      · rintro (h | h | h)
        · exact Or.inr (Or.inl h)
        · exact Or.inl h
        · exact Or.inr (Or.inr h)

/-- Sorting keeps exactly the documents it was given. -/
theorem mem_sort (o : UserOrder D) (docId : D → Nat) (z : D) :
    ∀ l, z ∈ sort o docId l ↔ z ∈ l
  -- Nothing in, nothing out.
  | [] => by simp [sort]
  -- The first document is inserted, and the rest holds by induction.
  | x :: xs => by rw [sort, mem_insert, mem_sort o docId z xs, List.mem_cons]

/-- Inserting a new document into a sorted list keeps it sorted. -/
theorem insert_sorted (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (x : D) :
    ∀ l, Sorted o docId l → x ∉ l → Sorted o docId (insert o docId x l)
  -- One document alone is sorted.
  | [], _, _ => by simp [insert, Sorted]
  | y :: ys, s, new => by
    -- `y` is before everything in its tail, and the tail is sorted.
    have p := List.pairwise_cons.mp s
    -- Split on whether `x` goes in front of `y`.
    unfold insert
    split
    · -- `x` is before `y`, so it is before everything after `y` too.
      rename_i lt
      refine List.pairwise_cons.mpr ⟨?_, s⟩
      intro z hz
      rcases List.mem_cons.mp hz with e | e
      · rw [e]; exact lt
      · exact full_lt_trans o docId x y z lt (p.1 z e)
    · -- `x` is not before `y` and is not `y`, so `y` is before `x`.
      rename_i nlt
      have ne : x ≠ y := fun e => new (by rw [e]; simp)
      have yx : full o docId y x = .lt := (full_total o docId inj x y ne).resolve_left nlt
      -- `x` is not in the tail either, so the tail stays sorted by induction.
      have newTail : x ∉ ys := fun h => new (List.mem_cons.mpr (Or.inr h))
      refine List.pairwise_cons.mpr ⟨?_, insert_sorted o docId inj x ys p.2 newTail⟩
      -- `y` is before `x` and before everything that was in the tail.
      intro z hz
      rcases (mem_insert o docId x z ys).mp hz with e | e
      · rw [e]; exact yx
      · exact p.1 z e

/-- Sorting a list that names each document once gives a sorted list. -/
theorem sort_sorted (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) :
    ∀ l : List D, l.Nodup → Sorted o docId (sort o docId l)
  -- Nothing is sorted.
  | [], _ => by simp [sort, Sorted]
  | x :: xs, once => by
    -- `x` is not in the rest, and the rest names each document once.
    have p := List.nodup_cons.mp once
    -- Insert `x` into the rest, sorted by induction.
    exact insert_sorted o docId inj x _ (sort_sorted o docId inj xs p.2)
      (fun h => p.1 ((mem_sort o docId x xs).mp h))

/-- **Sort, then limit: every node keeps the same documents.** Two nodes read
    the same documents, each once, in any order. If each sorts them all and
    only then applies the limit and offset, both keep the same documents in
    the same positions. -/
theorem page_after_sort (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (l₁ l₂ : List D)
    (once₁ : l₁.Nodup) (once₂ : l₂.Nodup) (same : ∀ x, x ∈ l₁ ↔ x ∈ l₂)
    (offset limit : Nat) :
    page offset limit (sort o docId l₁) = page offset limit (sort o docId l₂) := by
  -- Both sorted lists hold the same documents, so they are one list.
  rw [sorted_unique o docId _ _ (sort_sorted o docId inj l₁ once₁)
    (sort_sorted o docId inj l₂ once₂)
    (fun x => by rw [mem_sort, mem_sort]; exact same x)]

/-- **A scan in the full order may stop early.** If a scan already delivers
    the documents in the view's order, docID included, then stopping once it
    has read `offset + limit` of them gives the same page as reading them all
    and sorting. -/
theorem stop_early_in_full_order (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (scan : List D)
    (once : scan.Nodup) (inOrder : Sorted o docId scan) (offset limit : Nat) :
    page offset limit (scan.take (offset + limit)) =
      page offset limit (sort o docId scan) := by
  -- The scan is sorted already, so sorting it changes nothing.
  rw [sorted_unique o docId _ _ (sort_sorted o docId inj scan once) inOrder
    (fun x => mem_sort o docId x scan)]
  -- Taking `offset + limit` first leaves `limit` after the offset is dropped.
  simp [page, List.drop_take, List.take_take]
  -- What is left is arithmetic on the two lengths.
  omega

/-! ## The lens reads the query's order -/

/-- **Same documents, same lens output.** Two nodes read the same documents,
    each once, in any order. If each sorts them, applies the limit and feeds
    the result to the same lens, both get the same output. The lens is any
    function of the list it reads, so it may keep state across documents, and
    merge, drop or reorder them. -/
theorem lens_same_output {Out : Type} (o : UserOrder D) (docId : D → Nat)
    (inj : ∀ a b, docId a = docId b → a = b) (lens : List D → Out) (l₁ l₂ : List D)
    (once₁ : l₁.Nodup) (once₂ : l₂.Nodup) (same : ∀ x, x ∈ l₁ ↔ x ∈ l₂)
    (offset limit : Nat) :
    lens (page offset limit (sort o docId l₁)) =
      lens (page offset limit (sort o docId l₂)) :=
  -- Both nodes feed the lens one and the same list.
  congrArg lens (page_after_sort o docId inj l₁ l₂ once₁ once₂ same offset limit)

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

/-- The docIDs of the two tied documents: `false` has the smaller one. -/
def tieId : Bool → Nat
  -- `false` is document 0, `true` is document 1.
  | false => 0
  | true => 1

/-- **A limit before the docID order is not enough.** Two nodes hold the same
    two tied documents and read them in different orders, as short ID order
    can. If each stops its scan at the limit and sorts only what it read, the
    docID tie-break comes too late: they keep different documents. Sorting
    first, they keep the same one. -/
theorem limit_first_differs :
    sort tieAll tieId (page 0 1 [false, true]) ≠ sort tieAll tieId (page 0 1 [true, false]) ∧
    page 0 1 (sort tieAll tieId [false, true]) = page 0 1 (sort tieAll tieId [true, false]) := by
  -- Run both orders of work on both nodes.
  decide

/-- A user order that decides: document `true` comes before document `false`. -/
def trueFirst : UserOrder Bool where
  -- `true` before `false`; each document ties with itself.
  cmp := fun a b => match a, b with
    | true, false => .lt
    | false, true => .gt
    | _, _ => .eq
  -- Checked on every pair of the two documents.
  swap := by decide
  -- Checked on every triple of the two documents.
  le_trans := by decide

/-- **Feeding the lens by docID alone loses the user's order.** The user asks
    for `true` first, and `false` has the smaller docID. A lens that passes on
    what it reads (`id`) gives the user's order when it is fed the query's
    order, and the reverse when it is fed plain docID order. -/
theorem docid_feed_loses_order :
    id (sort trueFirst tieId [false, true]) = [true, false] ∧
    id (sort tieAll tieId [false, true]) = [false, true] := by
  -- Run both feeds.
  decide

/-! ## A Single view needs no top-level order -/

/-- What a lens that handles each document on its own writes, when it is fed
    the documents `fed` in that order: every output, with the document it
    came from. -/
def singleRun {Out : Type} (lens : D → List Out) (fed : List D) : List (D × Out) :=
  -- Run the lens on each document, and note the document beside each output.
  fed.flatMap (fun d => (lens d).map (fun out => (d, out)))

/-- The group of document `d`: its outputs, in the order they were written. -/
def groupOf {Out : Type} [DecidableEq D] (d : D) (outs : List (D × Out)) : List Out :=
  -- Keep the outputs noted beside `d`, and drop the note.
  (outs.filter (fun p => p.1 = d)).map Prod.snd

/-- The group of a joined list is the two groups joined. -/
theorem groupOf_append {Out : Type} [DecidableEq D] (d : D) (xs ys : List (D × Out)) :
    groupOf d (xs ++ ys) = groupOf d xs ++ groupOf d ys := by
  -- Filtering and dropping the note both work part by part.
  simp [groupOf]

/-- A document's own outputs are all in its group. -/
theorem groupOf_self {Out : Type} [DecidableEq D] (d : D) (outs : List Out) :
    groupOf d (outs.map (fun out => (d, out))) = outs := by
  -- One output at a time: each is noted beside `d`, so each is kept.
  induction outs with
  | nil => rfl
  | cons out rest ih => simpa [groupOf] using ih

/-- Another document's outputs are never in the group. -/
theorem groupOf_other {Out : Type} [DecidableEq D] (d x : D) (ne : x ≠ d) (outs : List Out) :
    groupOf d (outs.map (fun out => (x, out))) = [] := by
  -- One output at a time: each is noted beside `x`, so each is dropped.
  induction outs with
  | nil => rfl
  | cons out rest ih => simp [groupOf, ne]

/-- A document that was not read has an empty group. -/
theorem group_not_read {Out : Type} [DecidableEq D] (lens : D → List Out) (d : D) :
    ∀ fed : List D, d ∉ fed → groupOf d (singleRun lens fed) = []
  -- Nothing was read.
  | [], _ => rfl
  | x :: xs, absent => by
    -- `d` is neither the first document read nor among the rest.
    have ne : x ≠ d := fun e => absent (by rw [e]; simp)
    have rest : d ∉ xs := fun h => absent (List.mem_cons.mpr (Or.inr h))
    -- The first document adds nothing, and the rest add nothing by induction.
    have ih := group_not_read lens d xs rest
    simp only [singleRun] at ih ⊢
    rw [List.flatMap_cons, groupOf_append, groupOf_other d x ne, ih, List.append_nil]

/-- A document read once has exactly the lens's outputs for it as its group. -/
theorem group_read_once {Out : Type} [DecidableEq D] (lens : D → List Out) (d : D) :
    ∀ fed : List D, fed.Nodup → d ∈ fed → groupOf d (singleRun lens fed) = lens d
  -- `d` cannot be in an empty list.
  | [], _, here => absurd here (by simp)
  | x :: xs, once, here => by
    -- The first document is not among the rest, which name each document once.
    have p := List.nodup_cons.mp once
    by_cases e : x = d
    · -- `d` is the first document: its outputs come from here, and none from the rest.
      subst e
      have rest := group_not_read lens x xs p.1
      simp only [singleRun] at rest ⊢
      rw [List.flatMap_cons, groupOf_append, groupOf_self, rest, List.append_nil]
    · -- `d` is among the rest: the first document adds nothing to its group.
      have inRest : d ∈ xs := (List.mem_cons.mp here).resolve_left (fun h => e h.symm)
      have ih := group_read_once lens d xs p.2 inRest
      simp only [singleRun] at ih ⊢
      rw [List.flatMap_cons, groupOf_append, groupOf_other d x e, ih, List.nil_append]

/-- **A Single view gives the same groups in any read order.** Two nodes read
    the same documents, each once, in any order, and sort nothing. A lens that
    handles each document on its own gives every document the same outputs in
    the same order on both, so the blocks made from a group are the same. -/
theorem single_any_order {Out : Type} [DecidableEq D] (lens : D → List Out)
    (l₁ l₂ : List D) (once₁ : l₁.Nodup) (once₂ : l₂.Nodup)
    (same : ∀ x, x ∈ l₁ ↔ x ∈ l₂) (d : D) :
    groupOf d (singleRun lens l₁) = groupOf d (singleRun lens l₂) := by
  -- Both nodes read `d`, or neither did.
  by_cases h : d ∈ l₁
  · -- Read once on each: both groups are the lens's outputs for `d`.
    rw [group_read_once lens d l₁ once₁ h, group_read_once lens d l₂ once₂ ((same d).mp h)]
  · -- Read on neither: both groups are empty.
    rw [group_not_read lens d l₁ h, group_not_read lens d l₂ (fun k => h ((same d).mpr k))]

/-- A lens that is not Single: it passes on only the first document it reads. -/
def keepFirst (fed : List Bool) : List (Bool × Bool) :=
  -- Keep one document, noted beside itself.
  (fed.take 1).map (fun d => (d, d))

/-- **RED: the Single scope is needed.** Fed the same two documents in two
    orders, the lens that keeps the first one gives document `false` an output
    on one node and none on the other. Such a lens is All scope, so its input
    is always sorted. -/
theorem red_stateful_lens_needs_order :
    groupOf false (keepFirst [false, true]) ≠ groupOf false (keepFirst [true, false]) := by
  -- Run both read orders.
  decide

/-! ## Finding the type a related list holds

A list gets its docID key only once the planner knows which collection it
lists. A field names that collection in one of three ways. -/

/-- A collection the node lists. -/
structure Listed where
  -- Its collection ID.
  id : Nat
  -- The set of types it was defined with, and its place in that set.
  place : Option (Nat × Nat)
  deriving DecidableEq

/-- How a relation field names the type it lists. -/
inductive Target where
  -- By its collection ID.
  | byId (id : Nat)
  -- As the field's own type.
  | self
  -- By its place in the set the field's type was defined in.
  | member (place : Nat)

/-- The collection a field of `parent` lists, as the planner finds it. -/
def findTarget (listed : List Listed) (parent : Listed) : Target → Option Listed
  -- Look the ID up.
  | .byId id => listed.find? fun c => c.id == id
  -- The field's own type is the collection at hand.
  | .self => some parent
  -- Look for the collection with that place in the same set.
  | .member place => match parent.place with
    -- The parent is in a set: search it.
    | some (set, _) => listed.find? fun c => c.place == some (set, place)
    -- The parent is in none: the field names nothing.
    | none => none

/-- What a field names, when the node lists it. -/
def Names (listed : List Listed) (parent : Listed) : Target → Listed → Prop
  -- An ID names the collection that has it.
  | .byId id, c => c ∈ listed ∧ c.id = id
  -- The field's own type names the parent.
  | .self, c => c = parent
  -- A place names the collection there, in the parent's set.
  | .member place, c => c ∈ listed ∧ ∃ set own,
      parent.place = some (set, own) ∧ c.place = some (set, place)

/-- **Every related list whose type the node lists is found**, so its docID
    key is added, however the field names the type. -/
theorem every_related_list_is_found (listed : List Listed) (parent c : Listed) (t : Target)
    (named : Names listed parent t c) : (findTarget listed parent t).isSome := by
  -- One case for each way to name a type.
  cases t with
  -- By ID: `c` itself is one the search accepts.
  | byId id =>
    exact List.find?_isSome.mpr ⟨c, named.1, by simpa using named.2⟩
  -- The same type: always found.
  | self => rfl
  -- By place: `c` is one the search of the parent's set accepts.
  | member place =>
    obtain ⟨held, set, own, parent_place, c_place⟩ := named
    simp only [findTarget, parent_place]
    exact List.find?_isSome.mpr ⟨c, held, by simp [c_place]⟩

/-- The lookup before this rule: whatever the field names was taken for a
    collection ID, and neither of the other two is one. -/
def findById (listed : List Listed) : Target → Option Listed
  -- Look the ID up.
  | .byId id => listed.find? fun c => c.id == id
  -- No collection has the empty ID a self-reference carries.
  | .self => none
  -- No collection has a place in a set for its ID.
  | .member _ => none

/-- `Domain`, the first type of set 9, and `Route`, the second. -/
def domain : Listed := { id := 1, place := some (9, 0) }
/-- The second type of the same set. -/
def route : Listed := { id := 2, place := some (9, 1) }

/-- **RED: looking up by ID alone misses both.** A list of the same type and a
    list of `Route` in `Domain` got no docID key, so each node listed them in
    the order it had read them. -/
theorem red_lookup_by_id_misses_self_references :
    findById [domain, route] .self = none
      ∧ findById [domain, route] (.member 1) = none
      ∧ findTarget [domain, route] domain .self = some domain
      ∧ findTarget [domain, route] domain (.member 1) = some route := by
  -- Run all four lookups.
  decide

end ViewOutputOrder
