import Std.Tactic

/-!
A reader has one open container for each ancestor of its current position.
Closing a container gives its slot back, so two children start with the same
number already open. An edit starts with one object slot per path segment.

Rust: `value_depth`, `array_depth`, `open_depth`, `edit_depth` in
`crates/foundation/defra-core/src/json_crdt.rs`; `block_ops`, `deep_set` in
`crates/building-blocks/crdt/src/field/json.rs`. This is depth arithmetic on
values already in hand, not a proof of a parser, allocator or wire format.
-/

namespace JsonDepth

mutual
-- A value either opens no slot or opens one and walks its children.
inductive Value where
  | scalar : Value
  | object : Children → Value
  | array : Children → Value
-- A list of siblings, with no additional container of its own.
inductive Children where
  | empty : Children
  | next : Value → Children → Children
end

mutual
-- Measure a value without counting any of its enclosing containers.
def depth : Value → Nat
  | .scalar => 0
  | .object children | .array children => 1 + childrenDepth children
-- Choose the deepest sibling, not the sum of their depths.
def childrenDepth : Children → Nat
  | .empty => 0
  | .next child rest => max (depth child) (childrenDepth rest)
end

mutual
-- Record the peak starting with `opened` slots already occupied.
def peak (opened : Nat) : Value → Nat
  | .scalar => opened
  | .object children | .array children => siblingsPeak (opened + 1) children
-- Each child starts after the previous one's slots have been returned.
def siblingsPeak (opened : Nat) : Children → Nat
  | .empty => opened
  | .next child rest => max (peak opened child) (siblingsPeak opened rest)
end

mutual
-- Walking a value adds exactly its own depth to the enclosing count.
theorem peak_eq (opened : Nat) (value : Value) : peak opened value = opened + depth value := by
  cases value with
  | scalar => simp [peak, depth]
  | object children | array children =>
    simp [peak, depth, siblings_peak_eq (opened + 1) children, Nat.add_assoc]
-- Walking siblings adds only their largest depth to the enclosing count.
theorem siblings_peak_eq (opened : Nat) (children : Children) :
    siblingsPeak opened children = opened + childrenDepth children := by
  cases children with
  | empty => simp [siblingsPeak, childrenDepth]
  | next child rest =>
    simp only [siblingsPeak, childrenDepth, peak_eq opened child, siblings_peak_eq opened rest]
    omega
end

-- An empty object or list still occupies one slot.
theorem empty_containers_count (opened : Nat) :
    peak opened (.object .empty) = opened + 1 ∧ peak opened (.array .empty) = opened + 1 := by
  simp [peak, siblingsPeak]

-- A path names object ancestors; the edit describes what happens at its end.
inductive Edit where
  | map : Edit
  | set : Value → Edit
  | delete : Edit

-- A delete has no new container, but still spends the path's own budget.
def editDepth (segments : Nat) : Edit → Nat
  | .map => segments + 1
  | .set value => segments + depth value
  | .delete => segments

-- A set fits exactly when its value fits in the slots not already used by the path.
theorem set_fits_iff (segments limit : Nat) (value : Value) :
    editDepth segments (.set value) ≤ limit ↔ peak segments value ≤ limit := by
  rw [editDepth, peak_eq]

-- At the exact limit a scalar set and a delete fit, but a map or empty list does not.
theorem edit_boundary (limit : Nat) :
    editDepth limit (.set .scalar) ≤ limit ∧ editDepth limit .delete ≤ limit ∧
      limit < editDepth limit .map ∧ limit < editDepth limit (.set (.array .empty)) := by
  simp [editDepth, depth, childrenDepth]

-- Splitting a set of an object into its map and head child cannot spend more depth.
theorem split_object_fits (segments limit : Nat) (child : Value) (rest : Children)
    (fits : editDepth segments (.set (.object (.next child rest))) ≤ limit) :
    editDepth segments .map ≤ limit ∧ editDepth (segments + 1) (.set child) ≤ limit := by
  simp only [editDepth, depth, childrenDepth] at fits
  simp only [editDepth]
  omega

-- Moving to the next sibling cannot increase the remaining forest's depth.
theorem remaining_siblings_fit (opened limit : Nat) (child : Value) (rest : Children)
    (fits : siblingsPeak opened (.next child rest) ≤ limit) : siblingsPeak opened rest ≤ limit := by
  simp only [siblingsPeak] at fits
  omega

end JsonDepth
