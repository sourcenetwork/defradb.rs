-- The bridge must understand the whole conflict rule before inserting a row.
-- A missing column stops translation. A supplied SQL NULL is different:
-- insert that row without looking up or changing an existing row.
-- Rust: crates/database/pg-compat/src/bridge/dml.rs translate_upsert.
namespace PgConflictTarget -- Keep these rules together.

-- A number identifies an INSERT column. Missing names have no number.
def collect : List (Option Nat) → Option (List Nat) -- Walk the key in SQL order.
  | [] => some [] -- There are no more names to resolve.
  | none :: _ => none -- One missing name spoils the whole key.
  | some x :: xs => (collect xs).map (x :: ·) -- Keep this column if the rest succeed.

-- A successful traversal has neither skipped nor reordered a lookup.
theorem complete (xs : List (Option Nat)) (ys : List Nat) : -- Compare input and output.
    collect xs = some ys ↔ xs = ys.map some := by -- Every input must be present in order.
  induction xs generalizing ys with -- Work from the first name to the last.
  | nil => cases ys <;> simp [collect] -- No names can only yield an empty list.
  | cons x xs ih => -- Check the first lookup against the first result.
    cases x <;> cases ys <;> simp [collect, ih, and_assoc] -- Apply the same rule to the rest.
    exact and_comm -- The two checks agree in either order.

-- Prepare the two candidate filters only after resolving a nonempty key.
def predicates (xs : List (Option Nat)) : Option (List Nat × List Nat) := -- One pair or failure.
  if xs.isEmpty then none else (collect xs).map (fun ys => (ys, ys)) -- Share the ordered key.

-- Both candidate filters use the same complete, nonempty key.
theorem same_nonempty (xs : List (Option Nat)) (check update : List Nat) : -- Compare the pair.
    predicates xs = some (check, update) → -- Suppose the key was accepted.
    check = update ∧ check ≠ [] ∧ xs = check.map some := by -- Nothing was lost.
  intro h -- Keep the successful translation as evidence.
  unfold predicates at h -- Inspect the empty-key guard.
  split at h -- Try empty and nonempty inputs.
  · contradiction -- An empty key could not have succeeded.
  · rename_i present -- Remember that there was at least one name.
    cases found : collect xs with -- Inspect the lookup result.
    | none => simp [found] at h -- A missing name could not have succeeded.
    | some ys => -- All names were found.
      simp [found] at h -- Both filters came from this list.
      obtain ⟨rfl, rfl⟩ := h -- Replace both by that same list.
      have ordered := (complete xs _).mp found -- The list contains every name in order.
      refine ⟨rfl, ?_, ordered⟩ -- Only nonemptiness remains.
      intro empty -- Suppose the result were empty.
      simp [ordered, empty] at present -- Then the input was empty too, a contradiction.

-- The action tells us whether a matching row may change.
inductive Action where -- Three SQL forms reach this decision.
  | nothing -- Leave the match alone.
  | update -- Change the match.
  | conditional -- Change it only if WHERE holds.

-- A constraint name is not a list of resolved columns.
inductive Target where -- Distinguish the two forms of target.
  | named -- The bridge cannot infer the key from this name.
  | columns (xs : List (Option Nat)) -- Each requested name has a lookup result.

-- A successful plan always inserts on a miss; its lookup and update are optional.
abbrev Plan := Option (List Nat) × Option (List Nat) -- No filter means no operation.

-- Check the statement first, then decide which operations this row needs.
def translate (action : Action) (target : Target) (nulls : List Nat) : Option Plan := -- Only SQL NULL counts.
  match action, target with -- Reject unsupported syntax before examining values.
  | .conditional, _ => none -- Never drop a WHERE condition.
  | _, .named => none -- Never guess which columns a constraint uses.
  | a, .columns xs => -- Only an explicit column list remains.
    (predicates xs).map fun (check, update) => -- A bad key still fails, even on a NULL row.
      if check.any (fun key => nulls.contains key) then (none, none) -- Insert only.
      else (some check, if let .update := a then some update else none) -- DO NOTHING only checks.

-- No target can turn a conditional update into an unconditional one.
theorem reject_where (t : Target) (nulls : List Nat) : -- Try any target and row.
    translate .conditional t nulls = none := by -- No plan is produced.
  cases t <;> rfl -- Both target forms stop at the condition.

-- Neither action can use a named constraint as a column list.
theorem reject_named (a : Action) (nulls : List Nat) : -- Try every action and row.
    translate a .named nulls = none := by -- No plan is produced.
  cases a <;> rfl -- Each action reaches a refusal.

-- One SQL NULL anywhere in a valid key leaves an insert with neither lookup nor update.
theorem null_insert (a : Action) (xs : List (Option Nat)) (keys nulls : List Nat) -- Pick a row.
    (allowed : a ≠ .conditional) (valid : predicates xs = some (keys, keys)) -- The statement passed.
    (key : Nat) (member : key ∈ keys) (missingValue : key ∈ nulls) : -- One key value is NULL.
    translate a (.columns xs) nulls = some (none, none) := by -- Success, not rejection.
  have hit : keys.any (fun k => nulls.contains k) = true := by -- The scan finds that column.
    apply List.any_eq_true.mpr -- Show one matching position.
    exact ⟨key, member, by simpa using missingValue⟩ -- Its value is SQL NULL.
  cases a with -- Check the three SQL forms separately.
  | conditional => exact (allowed rfl).elim -- This form failed before row planning.
  | nothing | update => simp only [translate, valid, Option.map, hit, ↓reduceIte] -- Insert only.

end PgConflictTarget -- End of the bridge rules.
