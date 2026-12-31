-- Rust: crates/engine/query/src/planner/joins/aggregate_joins.rs apply_aggregate_joins
-- Rust: crates/engine/query/src/planner/joins/selection.rs build_selection_join_info
-- Rust: crates/engine/query/src/plan/type_join/type_join_many/children.rs build_grouped_array
-- Rust: crates/engine/query/src/planner/joins/sub_joins.rs apply_relation_sub_joins
-- Rust: crates/engine/query/src/plan/aggregate/count.rs accumulate_from_group
namespace NestedRelationCount

-- An author has several books. A displayed chapter and a filtered count can use
-- different joins. For each book, read just the bound slots, count all targets,
-- then project the number alongside its title. The author's own total is separate.
abbrev Inputs := List (List Nat)                 -- one list of accepted ids per target

def reduce (acc : Nat) : Inputs → Nat           -- count every target of this book
  | [] => acc                                   -- no more sources for this book
  | xs :: rest => reduce (acc + xs.length) rest  -- add only this target's rows

-- Reading one target at a time must count exactly as many ids as concatenation.
theorem countsAll (xs : Inputs) (a : Nat) : reduce a xs = a + xs.flatten.length := by
  induction xs generalizing a with               -- the incoming count changes at each step
  | nil => simp [reduce]                         -- even an empty join has a number
  | cons _ _ ih => simp [reduce, ih, Nat.add_assoc]  -- preserve the running total

structure Row where                              -- the inputs of one projection
  title : Nat                                    -- an already selected scalar
  shown : List Nat                               -- display slot, not the aggregate input
  bound : Inputs                                 -- targets after their own filters

def render (rows : List Row) :=                  -- project the author and all books together
  (rows.length, rows.map fun r => (r.title, reduce 0 r.bound)) -- zero anew for every row

-- The two totals coexist; neither a private array nor a prior count enters a book.
theorem perBook (rows : List Row) : render rows =
    (rows.length, rows.map fun r => (r.title, r.bound.flatten.length)) := by
  simp [render, countsAll]                       -- substitute the per-row result

end NestedRelationCount
