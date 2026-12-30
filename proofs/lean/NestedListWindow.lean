-- Rust: crates/engine/query/src/runner/query/nested.rs apply_relation_limits, collect, apply
-- Rust: crates/engine/query/src/planner/joins/child_plan.rs build_relation_child_plan
-- Rust: crates/engine/query/src/query_parse/parser.rs push_unique, same_relation_arguments
namespace NestedListWindow

-- Each book has its own ordered chapters. Taking a page of books and a
-- page of chapters must neither combine the lists nor drop chapters before
-- a count has read them. A join that already paged its row keeps that row.
def window (skip size : Nat) (xs : List Nat) := -- offset is independent of the bound
  if size = 0 then xs.drop skip else (xs.drop skip).take size -- zero leaves the tail intact

def render (owned : Bool) (skip size : Nat) (xs : List Nat) := -- a group or join can own the page
  (xs.length, if owned then xs else window skip size xs) -- count before slicing

-- Every parent reports its full count and a page taken from its own children.
theorem perRow (skip size : Nat) (xs ys : List Nat) : -- take two independent lists
    [xs,ys].map (render false skip size) = -- one shared page specification
      [(xs.length, window skip size xs), (ys.length, window skip size ys)] := by -- two independent pages
  rfl                                       -- neither row consumes its neighbor's offset

-- A row already paged by a join or a group must not lose its first items again.
theorem once (skip size : Nat) (xs : List Nat) : -- this row has an owner
    (render true skip size xs).2 = xs := by -- the display preserves the input
  rfl                                       -- an independently paged list stays intact

-- A zero cap does not stop the child scan, and the offset still applies.
theorem unbounded (skip : Nat) (xs : List Nat) : -- unbounded is not an empty page
    window skip 0 xs = xs.drop skip := by -- keep all rows after the offset
  rfl -- the zero branch has no take

-- Skipping all the available children leaves an empty list at every limit.
theorem pastEnd (skip size : Nat) (xs : List Nat) (past : xs.length ≤ skip) : -- at or beyond the end
    window skip size xs = [] := by -- even an unlimited page has no rows left
  simp [window, List.drop_eq_nil_of_le past] -- no child remains at or after the end

-- Two selections have the same output key. Their page arguments must agree.
-- A projected field is visible if either selection asked for it.
def sharedPage (a b : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) := -- two requests for one list
  if a = b then some (window a.1 a.2 xs, fun k => left k ∨ right k) -- one slice and both projections
  else none -- the key cannot represent two different pages

theorem shared (a : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) : -- requests agree
    sharedPage a a xs left right = some (window a.1 a.2 xs, fun k => left k ∨ right k) := by -- no second offset
  simp [sharedPage] -- the page agrees with itself

theorem conflict (a b : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) (h : a ≠ b) : -- two different pages
    sharedPage a b xs left right = none := by -- refuse rather than overwrite
  simp [sharedPage, h] -- use the differing arguments

end NestedListWindow
