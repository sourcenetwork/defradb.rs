import Std

/-!
# RoutedPage: an exact index decides the same page as the whole order

The story. A reader asks for the nearest `limit` documents it may read, after
skipping `offset` of them. A protected collection also asks a vector index for
the nearest candidates; the read check then hides the ones the reader may not
read. The scan below counts the rows that cleared the check, not the rows the
index returned, and stops widening once that count reaches `offset + limit`
(`ScanNode::page_is_short` with `AcceptedRows`).

What can happen: the index returns candidates in similarity order, but some are
hidden. If the scan stops while fewer than `offset + limit` readable rows are in
hand, the page is short (the bug `VectorRoutedPage_Red_CountEmitted` plants). If
the index cannot fill the page, the scan reads the whole collection instead and
skips what the routed phase already returned.

What must never happen: a page that differs from the whole order's page, or one
document reaching the reader twice.

Two laws are proved here, for an *exact* index: its candidates are a prefix of
the similarity order. An approximate index may order candidates differently
from the exhaustive scan, which is the same difference routing to an
approximate index already has without a read check; that is out of scope here.

1. `prefix_decides_page` and `stopping_rule`: if a prefix of the order holds at
   least `offset + limit` readable rows, the page of the readable rows in the
   prefix is the page of the readable rows in the whole order. This is the
   scan's stopping rule.
2. `fallback_nodup` and `fallback_membership`: the rows the routed phase
   produced, followed by the fallback's rows minus those, repeat nothing, and
   hold exactly the routed rows together with every fallback row.

Rust anchors:
- `ScanNode::page_is_short`, `ScanNode::wants_more_candidates`,
  `ScanNode::open_vector_stream`, `ScanNode::open_vector_fallback_scan`
  (`crates/engine/query/src/plan/scan.rs`);
- `PermissionFilterNode::may_pull`, `PermissionFilterNode::yield_allowed`
  (`crates/engine/query/src/plan/permission_filter.rs`);
- `AcceptedRows`
  (`crates/engine/query/src/planner/vector_routing.rs`).
-/

namespace RoutedPage

open List

/-- The reader's page: skip `offset` rows, then take `limit`, of `rows`. -/
def page {α : Type} (rows : List α) (offset limit : Nat) : List α :=
  (rows.drop offset).take limit

/--
Promise: the first `offset + limit` rows are untouched by what follows them.
Dropping and taking inside a prefix gives the same rows however long the rest
of the list is.
-/
theorem page_append_of_le {α : Type} (front rest : List α) (offset limit : Nat)
    (enough : offset + limit ≤ front.length) :
    page (front ++ rest) offset limit = page front offset limit := by
  -- Unfold the page into a drop followed by a take.
  unfold page
  -- The drop lands inside `front`, so the appended `rest` is still behind it.
  rw [drop_append_of_le_length (by omega)]
  -- The take also stays inside `front`: it never reaches `rest`.
  rw [take_append_of_le_length (by rw [length_drop]; omega)]

/--
Promise: a prefix holding `offset + limit` readable rows decides the page.
Filtering the whole order for readable rows filters the prefix, then the rest, in
that order; the page only ever sees the prefix's rows, so the rest cannot change
it.
-/
theorem prefix_decides_page {α : Type} (keep : α → Bool) (front rest : List α)
    (offset limit : Nat)
    (enough : offset + limit ≤ (front.filter keep).length) :
    page ((front ++ rest).filter keep) offset limit
      = page (front.filter keep) offset limit := by
  -- Filtering a concatenation filters each side, in order.
  rw [filter_append]
  -- The prefix's readable rows are long enough, so the page stops inside them.
  exact page_append_of_le _ _ _ _ enough

/--
Promise: the scan's stopping rule is sound. Once `offset + limit` readable rows
of the order are in hand, the page of the whole order is the page of those rows.
This is what makes `AcceptedRows` the right thing for the scan to count.
-/
theorem stopping_rule {α : Type} (keep : α → Bool) (order : List α)
    (seen : List α) (offset limit : Nat)
    (splits : ∃ rest, order = seen ++ rest)
    (enough : offset + limit ≤ (seen.filter keep).length) :
    page (order.filter keep) offset limit = page (seen.filter keep) offset limit := by
  -- Unpack the prefix into the rest of the order.
  obtain ⟨rest, rfl⟩ := splits
  -- Apply the prefix law.
  exact prefix_decides_page keep seen rest offset limit enough

/--
Promise: no row reaches the reader twice after a fallback. The routed rows are
distinct, the fallback rows are distinct, and a fallback row the routed phase
already returned is filtered out before it is emitted.
-/
theorem fallback_nodup {α : Type} [DecidableEq α]
    (routed fallback : List α)
    (routed_nodup : routed.Nodup) (fallback_nodup : fallback.Nodup) :
    (routed ++ fallback.filter (fun row => decide (row ∉ routed))).Nodup := by
  -- Append preserves distinctness when neither half repeats, and no row of the
  -- second half is in the first.
  show List.Pairwise (· ≠ ·) _
  rw [pairwise_append]
  refine ⟨routed_nodup, ?_, ?_⟩
  · -- Filtering keeps the fallback's distinctness.
    exact fallback_nodup.filter _
  · -- Every row of the filtered fallback is outside `routed`, so no routed row
    -- can equal one of them.
    intro routed_row in_routed fallback_row in_fallback
    have not_routed : fallback_row ∉ routed :=
      of_decide_eq_true (mem_filter.mp in_fallback).2
    -- An equality would put the fallback row back in `routed`.
    exact fun same => not_routed (same ▸ in_routed)

/--
Promise: what the scan emits is exactly the routed rows plus every fallback row.
A row is emitted when the index returned it, or when the collection read
supplied it; the filter removes only the repeat, so no row is lost and none is
invented.
-/
theorem fallback_membership {α : Type} [DecidableEq α]
    (routed fallback : List α) (row : α) :
    row ∈ routed ++ fallback.filter (fun other => decide (other ∉ routed))
      ↔ row ∈ routed ∨ row ∈ fallback := by
  -- A row is in the append when it is in either half.
  rw [mem_append, mem_filter]
  -- The filtered half holds exactly the fallback rows not in `routed`.
  constructor
  · rintro (in_routed | ⟨in_fallback, -⟩)
    · exact Or.inl in_routed
    · exact Or.inr in_fallback
  · rintro (in_routed | in_fallback)
    · exact Or.inl in_routed
    · -- A fallback row the routed phase already returned is the routed branch.
      by_cases already : row ∈ routed
      · exact Or.inl already
      · exact Or.inr ⟨in_fallback, by simpa using already⟩

end RoutedPage
