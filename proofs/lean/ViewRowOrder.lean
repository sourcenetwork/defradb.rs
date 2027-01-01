/-!
# A view orders the rows it reads from another view itself

The story. A view can read another view: call them the outer and the inner
view. The outer view puts the inner view's rows into groups and computes each
group's output on its own. Some outer views depend on the order of the rows in
a group: one with `limit: 10` keeps the first ten, and a lens may keep only the
first row it reads.

Who acts: the inner view, which hands over its rows, and the outer view, which
reads them. What can happen: the inner view hands its rows over in any order.
It may be stored or run live, its storage may be changed, and outer views may
be added and removed above it. What must never happen: two nodes with the same
source documents give an outer view different output; changing how the inner
view is stored changes what the outer view returns; or the inner view has to
know what reads it.

The design. Every row has a row key that does not depend on the order it was
handed over in: the grouping ID of the inner view's group it belongs to, then
its output index in that group. A source document's row key is its docID, with
index 0. A view that reads rows sorts each of its own groups by the user's
keys, then by row key, as a view over a collection sorts by the user's keys,
then by docID (`ViewOutputOrder.lean`). The inner view promises only which rows
it has and their keys.

How each kind of inner view gets its row keys:

* Single, Root, Host and host tuple views group by docIDs, and `groupBy` views
  by their values, so a live query knows the grouping ID as a build does;
* an All scope view is one group, so the index alone orders its rows, and an
  outer view reads them in the order the inner view chose
  (`all_inner_keeps_order`);
* a view that itself reads a view has the row key of what it read where a view
  over a collection has a docID. So keys are built one layer at a time, for a
  stack of any height (`stack_same`).

We prove:

* the outer view's output is the same whatever order its rows arrive in
  (`arrival_order_never_shows`), so also whether the inner view is stored or
  live (`storage_mode_never_shows`);
* a view's own rows have distinct row keys (`rows_have_own_keys`), so the next
  view up can sort by them;
* the same holds for any stack of views (`stack_same`);
* a group of one row needs no sort (`one_row_needs_no_sort`), so a view whose
  groups each read one row pays nothing;
* RED: a view that takes its rows in arrival order gives two nodes different
  output (`red_arrival_order`);
* RED: grouping IDs without the output index leave ties (`red_key_without_index`).

Assumed, not proved here: a group's grouping ID names one group
(`ViewGroupingId.lean`), a `groupBy` view's live groups are its stored ones
(#4019), and a view's query and lens are deterministic. A view given no rows is
modelled as giving none.

The Rust this models. `crates/engine/query/src/plan/row_key.rs`: `RowKey` is a
row's `group` and `index`, `RowKeys::group_of` is `groupOf`, and
`RowKeys::next_key` numbers a group's outputs as `tag` does.
`crates/engine/query/src/plan/orderby.rs` (`OrderByNode::compare_docs_static`)
is `rowLe`: the user's keys, then the row key.
`crates/engine/query/src/planner/view_source.rs` (`Planner::view_source_select`)
makes an outer view sort its rows, unless each of its groups reads one.

Four places where the Rust does less work than the model for the same order:

* only the order of the groups matters, so a group's bytes are its grouping ID
  for a Single view, but its docID for a Root or Host one, the order such a view
  is still stored in (#4773);
* a stored view hands its rows over already in row key order, so
  `crates/engine/query/src/plan/cached_view_fetcher.rs` (`CachedViewFetcher`)
  gives each its position, as one group, and an outer view with no `order` does
  not sort them again (`crates/engine/query/src/planner/cached_view_builder.rs`,
  `build_cached_view_plan`);
* a view that is not All scope and reads another view keeps each row's group and
  numbers its own outputs within it;
* the numbering counts outputs as they come, which is right because an input's
  outputs are written together, and a group's rows arrive in index order.
-/

namespace ViewRowOrder

/-! ## Rows and their keys -/

/-- One row handed from a view, or a collection, to the view that reads it. -/
structure Row (V : Type) where
  -- The grouping ID of the group the row belongs to; a document's docID.
  group : Nat
  -- The row's place in that group's output; 0 for a document.
  index : Nat
  -- What the row holds.
  value : V

variable {V : Type}

/-- Row keys in order: the lower grouping ID first, then the lower index. -/
def keyLe (a b : Row V) : Bool :=
  -- Only rows of one group are told apart by the index.
  decide (a.group < b.group ∨ (a.group = b.group ∧ a.index ≤ b.index))

/-- No two different rows of a list have the same row key. -/
def OwnKeys (rows : List (Row V)) : Prop :=
  -- The same group and the same index mean the same row.
  ∀ a ∈ rows, ∀ b ∈ rows, a.group = b.group → a.index = b.index → a = b

/-! ## A view -/

/-- What decides a view's output from the rows it reads. -/
structure View (V : Type) where
  -- The grouping ID of the group of this view that a row it reads goes into.
  groupOf : Row V → Nat
  -- The user's `order`: is the first value allowed before the second?
  userLe : V → V → Bool
  -- The user's order chains along.
  trans : ∀ a b c, userLe a b = true → userLe b c = true → userLe a c = true
  -- The user's order lets one of any two values go first.
  total : ∀ a b, (userLe a b || userLe b a) = true
  -- The query and the lens: one group's values, in order, to its outputs.
  run : List V → List V

/-- The order a view reads a group in: the user's keys, then the row key. -/
def rowLe (v : View V) (a b : Row V) : Bool :=
  -- The user's order must allow it, and where it allows both ways the row key decides.
  v.userLe a.value b.value && (!v.userLe b.value a.value || keyLe a b)

/-- The reading order chains along. -/
theorem rowLe_trans (v : View V) (a b c : Row V)
    (h1 : rowLe v a b = true) (h2 : rowLe v b c = true) : rowLe v a c = true := by
  -- Spell out what each comparison says.
  simp only [rowLe, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true'] at h1 h2 ⊢
  -- The user's order allows `a` before `c`.
  refine ⟨v.trans _ _ _ h1.1 h2.1, ?_⟩
  -- Does it also allow `c` before `a`?
  cases hca : v.userLe c.value a.value
  · -- No: the user's keys decide.
    exact Or.inl rfl
  · -- Yes: then all three tie, and both row key comparisons were used.
    right
    have hba : v.userLe b.value a.value = true := v.trans _ _ _ h2.1 hca
    have hcb : v.userLe c.value b.value = true := v.trans _ _ _ hca h1.1
    have k1 : keyLe a b = true := by simpa [hba] using h1.2
    have k2 : keyLe b c = true := by simpa [hcb] using h2.2
    -- Row keys are numbers, so they chain along.
    simp only [keyLe, decide_eq_true_eq] at k1 k2 ⊢
    omega

/-- Of any two rows, one may go first. -/
theorem rowLe_total (v : View V) (a b : Row V) :
    (rowLe v a b || rowLe v b a) = true := by
  -- The user's order allows one way round, and so do the row keys.
  have ht := v.total a.value b.value
  have hk : keyLe a b = true ∨ keyLe b a = true := by
    simp only [keyLe, decide_eq_true_eq]
    omega
  -- Try every answer the user's order can give.
  unfold rowLe
  cases h1 : v.userLe a.value b.value <;> cases h2 : v.userLe b.value a.value <;>
    simp_all

/-- Two rows that may each go first are one row, when rows have their own keys. -/
theorem rowLe_antisymm (v : View V) {rows : List (Row V)} (own : OwnKeys rows)
    (a b : Row V) (ha : a ∈ rows) (hb : b ∈ rows)
    (h1 : rowLe v a b = true) (h2 : rowLe v b a = true) : a = b := by
  -- The user's keys tie, so the row keys decided both ways.
  simp only [rowLe, Bool.and_eq_true, Bool.or_eq_true, Bool.not_eq_true'] at h1 h2
  have k1 : keyLe a b = true := by simpa [h2.1] using h1.2
  have k2 : keyLe b a = true := by simpa [h1.1] using h2.2
  -- So the row keys are equal, and equal keys mean one row.
  simp only [keyLe, decide_eq_true_eq] at k1 k2
  exact own a ha b hb (by omega) (by omega)

/-- The rows a view reads for its group `k`, in the order it reads them. -/
def groupRows (v : View V) (rows : List (Row V)) (k : Nat) : List (Row V) :=
  -- Pick the group's rows, then sort them.
  (rows.filter fun r => v.groupOf r == k).mergeSort (rowLe v)

/-- Give a group's outputs their row keys: the group, and each one's place. -/
def tag (k : Nat) (values : List V) : List (Row V) :=
  -- Number the outputs from 0.
  values.zipIdx.map fun (value, index) => ⟨k, index, value⟩

/-- The groups a view has over some rows, each once, by grouping ID. -/
def groups (v : View V) (rows : List (Row V)) : List Nat :=
  -- Each row's group, sorted, with repeats dropped.
  ((rows.map v.groupOf).mergeSort fun a b => decide (a ≤ b)).eraseDups

/-- A view's own rows: each group's outputs, with their row keys. -/
def output (v : View V) (rows : List (Row V)) : List (Row V) :=
  -- Each group runs on its own sorted rows alone.
  (groups v rows).flatMap fun k => tag k (v.run ((groupRows v rows k).map Row.value))

/-! ## The order rows arrive in never shows -/

/-- Handing over rows in another order keeps their keys their own. -/
theorem ownKeys_perm {rows rows' : List (Row V)} (same : rows.Perm rows')
    (own : OwnKeys rows) : OwnKeys rows' := by
  -- Both lists hold the same rows.
  intro a ha b hb
  exact own a (same.mem_iff.mpr ha) b (same.mem_iff.mpr hb)

/-- A group is read in the same order whatever order its rows arrive in. -/
theorem groupRows_same (v : View V) {rows rows' : List (Row V)}
    (own : OwnKeys rows) (same : rows.Perm rows') (k : Nat) :
    groupRows v rows k = groupRows v rows' k := by
  -- Two sorted lists of the same rows are equal when no two rows tie.
  refine List.Perm.eq_of_sorted (le := fun a b => rowLe v a b = true) ?_
    (List.sorted_mergeSort (rowLe_trans v) (rowLe_total v) _)
    (List.sorted_mergeSort (rowLe_trans v) (rowLe_total v) _) ?_
  · -- No two different rows tie: every row in either list is one of `rows`.
    intro a b ha hb
    have ha' := (List.mem_filter.mp (List.mem_mergeSort.mp ha)).1
    have hb' := (List.mem_filter.mp (List.mem_mergeSort.mp hb)).1
    exact rowLe_antisymm v own a b ha' (same.mem_iff.mpr hb')
  · -- Sorting and picking a group keep the rows the same.
    exact (List.mergeSort_perm _ _).trans
      ((same.filter _).trans (List.mergeSort_perm _ _).symm)

/-- A view has the same groups whatever order the rows arrive in. -/
theorem groups_same (v : View V) {rows rows' : List (Row V)}
    (same : rows.Perm rows') : groups v rows = groups v rows' := by
  -- It is enough that the sorted grouping IDs are equal.
  unfold groups
  congr 1
  refine List.Perm.eq_of_sorted (le := fun a b => decide (a ≤ b) = true) ?_
    (List.sorted_mergeSort ?_ ?_ _) (List.sorted_mergeSort ?_ ?_ _) ?_
  -- Two numbers each no greater than the other are equal.
  · intro a b _ _ h1 h2
    simp only [decide_eq_true_eq] at h1 h2
    omega
  -- "No greater than" chains along and covers any two numbers, for each list.
  · intro a b c h1 h2
    simp only [decide_eq_true_eq] at h1 h2 ⊢
    omega
  · intro a b
    simp only [Bool.or_eq_true, decide_eq_true_eq]
    omega
  · intro a b c h1 h2
    simp only [decide_eq_true_eq] at h1 h2 ⊢
    omega
  · intro a b
    simp only [Bool.or_eq_true, decide_eq_true_eq]
    omega
  -- Both lists hold the same grouping IDs.
  · exact (List.mergeSort_perm _ _).trans
      ((same.map _).trans (List.mergeSort_perm _ _).symm)

/-- **Arrival order never shows.** A view gives the same output, in the same
    groups and with the same row keys, whatever order the rows it reads arrive
    in. -/
theorem arrival_order_never_shows (v : View V) {rows rows' : List (Row V)}
    (own : OwnKeys rows) (same : rows.Perm rows') :
    output v rows = output v rows' := by
  -- The groups are the same, and each is read in the same order.
  unfold output
  rw [groups_same v same]
  congr 1
  funext k
  rw [groupRows_same v own same k]

/-- Each of a group's tagged outputs is the output at its index. -/
theorem mem_tag {k : Nat} {values : List V} {r : Row V} (h : r ∈ tag k values) :
    r.group = k ∧ values[r.index]? = some r.value := by
  -- A tagged row comes from one numbered output.
  obtain ⟨⟨value, index⟩, hmem, rfl⟩ := List.mem_map.mp h
  exact ⟨rfl, List.mem_zipIdx_iff_getElem?.mp hmem⟩

/-- **Rows have their own keys.** No two rows a view gives share a row key, so
    a view above it can sort by them. -/
theorem rows_have_own_keys (v : View V) (rows : List (Row V)) :
    OwnKeys (output v rows) := by
  intro a ha b hb hg hi
  -- Each row is one group's output at its index.
  obtain ⟨ka, _, ta⟩ := List.mem_flatMap.mp ha
  obtain ⟨kb, _, tb⟩ := List.mem_flatMap.mp hb
  obtain ⟨ga, va⟩ := mem_tag ta
  obtain ⟨gb, vb⟩ := mem_tag tb
  -- The groups are the same, so are the outputs, and so is the place in them.
  have hk : ka = kb := by rw [← ga, ← gb, hg]
  subst hk
  rw [hi, vb] at va
  -- So the values are equal too.
  cases a; cases b
  simp_all

/-- **Storage mode never shows.** An outer view gives the same output whether
    the inner view's rows come from storage in one order or from a live run in
    another. -/
theorem storage_mode_never_shows (outer inner : View V)
    {rows stored live : List (Row V)}
    (s : stored.Perm (output inner rows)) (l : live.Perm (output inner rows)) :
    output outer stored = output outer live := by
  -- Both hold the inner view's rows, which have their own keys.
  exact arrival_order_never_shows outer
    (ownKeys_perm s.symm (rows_have_own_keys inner rows)) (s.trans l.symm)

/-! ## A stack of views -/

/-- `out` is what a stack of views, the top one first, may hand over for some
    source documents: each view hands its rows over in any order it likes. -/
def Served : List (View V) → List (Row V) → List (Row V) → Prop
  -- No views: the documents, in any order.
  | [], docs, out => out.Perm docs
  -- A view over the rest: its rows in any order, from what the rest handed over.
  | v :: below, docs, out => ∃ mid, Served below docs mid ∧ out.Perm (output v mid)

/-- What a stack hands over has its own row keys. -/
theorem served_own {docs : List (Row V)} (own : OwnKeys docs) :
    ∀ (views : List (View V)) {out : List (Row V)}, Served views docs out → OwnKeys out
  -- No views: the documents have their own docIDs.
  | [], _, h => ownKeys_perm h.symm own
  -- A view's own rows always do.
  | v :: _, _, ⟨mid, _, h⟩ => ownKeys_perm h.symm (rows_have_own_keys v mid)

/-- **A whole stack agrees.** Two nodes with the same source documents serve
    the same rows with the same row keys from any stack of views, whatever
    order each layer on each node handed its rows over in. -/
theorem stack_same {docs docs' : List (Row V)} (own : OwnKeys docs)
    (same : docs.Perm docs') :
    ∀ (views : List (View V)) {out out' : List (Row V)},
      Served views docs out → Served views docs' out' → out.Perm out'
  -- No views: both nodes hold the same documents.
  | [], _, _, h, h' => (h.trans same).trans h'.symm
  -- The layers below agree, so this view gives the same output on both nodes.
  | v :: below, _, _, ⟨mid, hm, h⟩, ⟨mid', hm', h'⟩ => by
    have sameMid : mid.Perm mid' := stack_same own same below hm hm'
    rw [← arrival_order_never_shows v (served_own own below hm) sameMid] at h'
    exact h.trans h'.symm

/-! ## Where no sort is needed, and what an All scope inner view keeps -/

/-- **One row needs no sort.** A group that reads one row reads it as it came. -/
theorem one_row_needs_no_sort (v : View V) (rows : List (Row V)) (k : Nat) (r : Row V)
    (one : (rows.filter fun x => v.groupOf x == k) = [r]) : groupRows v rows k = [r] := by
  -- Sorting a list of one row changes nothing.
  simp [groupRows, one]

/-- Outputs numbered upwards are in row key order. -/
theorem tag_sorted (v : View V) (ties : ∀ a b, v.userLe a b = true) (k : Nat) :
    ∀ (values : List V) (start : Nat),
      ((values.zipIdx start).map fun (value, index) => (⟨k, index, value⟩ : Row V)).Pairwise
        fun a b => rowLe v a b = true
  -- Nothing to order.
  | [], _ => by simp
  -- The first output's index is below every later one's.
  | value :: rest, start => by
    rw [List.zipIdx_cons, List.map_cons, List.pairwise_cons]
    refine ⟨?_, tag_sorted v ties k rest (start + 1)⟩
    intro b hb
    obtain ⟨⟨w, i⟩, hmem, rfl⟩ := List.mem_map.mp hb
    -- Later outputs are numbered from `start + 1`.
    have hi : start + 1 ≤ i := List.le_snd_of_mem_zipIdx hmem
    have key : keyLe (⟨k, start, value⟩ : Row V) ⟨k, i, w⟩ = true :=
      decide_eq_true (Or.inr ⟨rfl, Nat.le_of_succ_le hi⟩)
    -- The user's keys tie, so the row key decides.
    simp only [rowLe, ties, key, Bool.or_true, Bool.and_true]

/-- **An All scope inner view keeps its order.** With no `order` of its own, an
    outer view reads one group's rows in the order that group gave them. -/
theorem all_inner_keeps_order (outer : View V) (ties : ∀ a b, outer.userLe a b = true)
    (k : Nat) (values : List V) :
    (tag k values).mergeSort (rowLe outer) = tag k values :=
  -- The rows are already in row key order.
  List.mergeSort_of_sorted (tag_sorted outer ties k values 0)

/-! ## RED: what goes wrong without the rule -/

/-- **RED: taking rows as they arrive.** An outer view with `limit: 1` that
    does not sort keeps a different row on two nodes that hold the same rows. -/
theorem red_arrival_order :
    ∃ here there : List (Row Nat), here.Perm there ∧ OwnKeys here ∧
      (here.map Row.value).take 1 ≠ (there.map Row.value).take 1 := by
  -- Two rows, handed over in opposite orders.
  refine ⟨[⟨1, 0, 10⟩, ⟨2, 0, 20⟩], [⟨2, 0, 20⟩, ⟨1, 0, 10⟩], List.Perm.swap _ _ _, ?_, ?_⟩
  · -- Their groups differ, so their keys do.
    intro a ha b hb hg _
    simp only [List.mem_cons, List.not_mem_nil, or_false] at ha hb
    rcases ha with rfl | rfl <;> rcases hb with rfl | rfl <;> simp_all
  · -- One node keeps 10, the other 20.
    decide

/-- **RED: a row key without the index.** When a lens writes two rows for one
    document, sorting by grouping ID alone allows both orders. -/
theorem red_key_without_index :
    ∃ here there : List (Row Nat), here.Perm there ∧ here ≠ there ∧
      here.Pairwise (fun a b => a.group ≤ b.group) ∧
      there.Pairwise (fun a b => a.group ≤ b.group) := by
  -- One group's two rows, in both orders.
  refine ⟨[⟨1, 0, 10⟩, ⟨1, 1, 20⟩], [⟨1, 1, 20⟩, ⟨1, 0, 10⟩], List.Perm.swap _ _ _, ?_, ?_, ?_⟩
  · -- They start with different rows.
    simp
  · -- The grouping IDs are equal, so this order is allowed.
    simp
  · -- And so is this one.
    simp

end ViewRowOrder
