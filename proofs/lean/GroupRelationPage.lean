-- Rust: crates/engine/query/src/plan/type_join/type_join_many/children.rs scan_children_of, build_grouped_array
-- Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits
-- A reader asks for one author's books, one rating group at a time.
-- Two books can have the same rating. Stopping after one book loses a
-- member of the first group. A plain page of books can still stop early.
namespace GroupRelationPage  -- Keep these claims about this one paging rule.

-- The input is one parent's rows in scan order. A group may need even the last row.
def scan {α : Type} (grouped : Bool) (rows : List α) (offset cap : Nat) :=
  if grouped then rows else rows.take (offset + cap)  -- Keep everything for groups, or just enough books for this page.

-- The page size counts entries of the list we pass in: finished groups or individual books.
def window {α : Type} (rows : List α) (offset cap : Nat) :=
  (rows.drop offset).take cap  -- Skip earlier entries, then return at most the requested number.

-- For any grouping rule, paging the finished groups agrees with grouping the full input first.
theorem complete {α β : Type} (group : List α → List β) (rows : List α) (offset cap : Nat) :
    window (group (scan true rows offset cap)) offset cap = window (group rows) offset cap := by  -- Compare the two pages.
  rfl  -- The grouped scan keeps every row, so both sides feed the same list to the same rule.

-- For a page of books, reading only through the end of the page gives the full scan's answer.
theorem ungrouped {α : Type} (rows : List α) (offset cap : Nat) :
    window (scan false rows offset cap) offset cap = window rows offset cap := by  -- Compare early stop with full scan.
  simp [window, scan, List.drop_take, Nat.add_sub_cancel_left, List.take_take]  -- After skipping the offset, both keep at most cap books.

-- Using the plain page rule for groups loses the second book rated one.
theorem lost_member : (scan false [1,1,2] 0 1).count 1 ≠ [1,1,2].count (1 : Nat) := by decide  -- Compare one match with two.

end GroupRelationPage  -- End of the paging claims.
