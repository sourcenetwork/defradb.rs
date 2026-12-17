import Std.Tactic

/-!
A reader has one open container for each ancestor of its current position.
Closing a container gives its slot back, so two children start with the same
number already open. An edit starts with one object slot per path segment.

Rust: `value_depth`, `array_depth`, `open_depth`, `edit_depth` in
`crates/foundation/defra-core/src/json_crdt.rs`; `block_ops`, `deep_set` in
`crates/building-blocks/crdt/src/field/json.rs`. `Index::racers` in
`json_crdt.rs` supplies the candidates that can imply an ancestor map.
In `crates/database/db/src/index/manager/value_extraction.rs`, `previous_index_values`
selects owned rows and `index_update` lets `carry_index_values` reuse their opaque
leaves only when the indexed bytes match. `Frame::recorded` and `Frame::owns_legacy_key`
in `crates/database/db/src/index/deferred/record.rs` select rows for `live_entry_keys`
in `crates/database/db/src/index/manager/deferred.rs` by index and document together.
This is not a proof of a parser, allocator or wire format.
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

-- A delete walks a flat list and contributes no containers at any path.
def editDepth (segments : Nat) : Edit → Nat
  | .map => segments + 1
  | .set value => segments + depth value
  | .delete => 0

-- A delete on even the longest old path can still be decoded and replayed.
theorem delete_fits (segments limit : Nat) : editDepth segments .delete ≤ limit := by
  simp [editDepth]

-- A set fits exactly when its value fits in the slots not already used by the path.
theorem set_fits_iff (segments limit : Nat) (value : Value) :
    editDepth segments (.set value) ≤ limit ↔ peak segments value ≤ limit := by
  rw [editDepth, peak_eq]

-- At the exact limit a scalar set and a delete fit, but a map or empty list does not.
theorem edit_boundary (limit : Nat) :
    editDepth limit (.set .scalar) ≤ limit ∧ editDepth limit .delete ≤ limit ∧
      limit < editDepth limit .map ∧ limit < editDepth limit (.set (.array .empty)) := by
  simp [editDepth, depth, childrenDepth]

-- Only a descendant set or map can imply an ancestor map in a path race.
def hasImpliedMap : List Edit → Bool
  | [] => false
  | .delete :: rest => hasImpliedMap rest
  | _ :: _ => true

-- Adding a descendant delete anywhere cannot make an ancestor a map.
theorem descendant_delete_implies_no_map (before after : List Edit) :
    hasImpliedMap (before ++ (.delete :: after)) = hasImpliedMap (before ++ after) := by
  induction before with
  | nil => rfl
  | cons edit rest ih =>
      cases edit <;> simp [hasImpliedMap, ih]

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

-- An entry belongs to one index and one document in that index.
abbrev Owner := Nat × Nat

-- Ignore previous sibling columns: each new sibling choice needs every
-- tuple whose index and document both match the position being moved.
def movedKeys (owner : Owner) (rows : List (Owner × α)) (siblings : List β) : List (α × β) :=
  (rows.filter (fun row => row.1 == owner)).flatMap fun row =>
    siblings.map fun sibling => (row.2, sibling)

-- Every new combination has a real owned tuple and a current sibling choice,
-- and no such combination is lost. No sibling choices means no keys on delete.
theorem moved_keys_iff (owner : Owner) (rows : List (Owner × α)) (siblings : List β)
    (leaf : α) (sibling : β) :
    (leaf, sibling) ∈ movedKeys owner rows siblings ↔
      (owner, leaf) ∈ rows ∧ sibling ∈ siblings := by
  -- Expose both parts of the owner so a matching row supplies both.
  obtain ⟨index, doc⟩ := owner
  simp [movedKeys, List.mem_flatMap, List.mem_map, Prod.exists, and_assoc, and_left_comm, and_comm]

-- A legacy record may name another document in this index or an entry in
-- another index. Neither contributes a leaf or prevents the other moves.
theorem foreign_key_ignored (owner other : Owner) (foreign : other ≠ owner)
    (leaf : α) (rows : List (Owner × α)) (siblings : List β) :
    movedKeys owner ((other, leaf) :: rows) siblings = movedKeys owner rows siblings := by
  -- The first pair fails the ownership test, leaving the same list to move.
  simp [movedKeys, foreign]

end JsonDepth
