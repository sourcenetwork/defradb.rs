/-!
Each book has its own ordered chapters. Taking a page of books and a
page of chapters must neither combine the lists nor drop chapters before
a count has read them. A join that already paged its row keeps that row.
A single book can hold the same list. Two requests for a count can name
their inputs in either order, but neither can lose or repeat an input.

Rust: crates/engine/query/src/runner/query/nested.rs
`QueryRunner::apply_relation_limits`, `RelationWindow::collect`, `RelationWindow::apply`
Rust: crates/engine/query/src/planner/joins/child_plan.rs
`build_relation_child_plan`
Rust: crates/engine/query/src/mapper/types.rs
`Limit::relation_bound`
Rust: crates/engine/query/src/planner/joins/selection.rs
`build_selection_join_info`
Rust: crates/engine/query/src/query_parse/parser.rs
`push_unique`, `same_relation_arguments`, `same_aggregate_arguments`
-/
namespace NestedListWindow
def window (skip size : Nat) (xs : List Nat) := -- offset is independent of the bound
  if size = 0 then xs.drop skip else (xs.drop skip).take size -- zero leaves the tail intact

def render (owned : Bool) (skip size : Nat) (xs : List Nat) := -- a group or join can own the page
  (xs.length, if owned then xs else window skip size xs) -- count before slicing

-- Every parent reports its full count and a page taken from its own children.
theorem perRow (skip size : Nat) (xs ys : List Nat) : -- take two independent lists
    [xs,ys].map (render false skip size) = -- one shared page specification
      [(xs.length, window skip size xs), (ys.length, window skip size ys)] := by -- two independent pages
  rfl                                       -- neither row consumes its neighbor's offset

-- Following a link to one book gives its chapters the same page as a book in a list.
theorem throughObject (skip size : Nat) (xs : List Nat) : -- one present object
    (some xs).map (render false skip size) = some (xs.length, window skip size xs) := by -- descend into that book
  rfl -- the page belongs to the child list, not the object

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

-- Two scalar selections share a name and response key. Either can be unaliased.
def keepsBare (first second : Bool) : Bool := -- true means the field was requested without an alias
  if second then true else first -- a repeated alias cannot erase an earlier bare field

-- Merging preserves a bare selection in either order and cannot invent one.
theorem bare (first second : Bool) : keepsBare first second = (first || second) := by -- compare with the original pair
  cases second <;> cases first <;> rfl -- check both mixed orders and both equal pairs

-- Two selections have the same output key. Their page arguments must agree.
-- A projected field is visible if either selection asked for it.
def sharedPage (a b : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) := -- two requests for one list
  if a = b then some (window a.1 a.2 xs, fun k => left k ∨ right k) -- one slice and both projections
  else none -- the key cannot represent two different pages

-- Requests for the same page share one slice containing both sets of fields.
theorem shared (a : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) : -- one agreed offset and size
    sharedPage a a xs left right = some (window a.1 a.2 xs, fun k => left k ∨ right k) := by -- no second offset
  simp [sharedPage] -- the page agrees with itself

-- Requests for two different pages under one key are rejected.
theorem conflict (a b : Nat × Nat) (xs : List Nat) (left right : Nat → Prop) (h : a ≠ b) : -- the pages disagree
    sharedPage a b xs left right = none := by -- refuse rather than overwrite
  simp [sharedPage, h] -- use the differing arguments

-- Each pair stands for a name and its whole argument, including the filter source.
def sharedTargets (first second kept : List (Nat × Nat)) : Prop := -- two requests and one execution order
  first.Perm second ∧ kept = first -- match each input exactly once and keep the original order

-- Swapping two named arguments does not change the order in which their aggregate runs.
theorem reordered (a b : Nat × Nat) (rest : List (Nat × Nat)) : -- two targets and any others
    sharedTargets (a :: b :: rest) (b :: a :: rest) (a :: b :: rest) := by -- keep the first list
  constructor -- check the match and the order separately
  · apply List.Perm.swap -- the two lists differ by one swap
  · rfl -- execution uses the untouched first list

end NestedListWindow

#print axioms NestedListWindow.perRow
#print axioms NestedListWindow.throughObject
#print axioms NestedListWindow.once
#print axioms NestedListWindow.unbounded
#print axioms NestedListWindow.pastEnd
#print axioms NestedListWindow.bare
#print axioms NestedListWindow.shared
#print axioms NestedListWindow.conflict
#print axioms NestedListWindow.reordered
