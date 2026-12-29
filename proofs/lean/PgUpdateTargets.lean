-- Rust: crates/database/pg-compat/src/bridge/dml.rs validate_assignment_targets, describe_target
-- Rust: crates/database/pg-compat/src/bridge/mod.rs translate_statement
-- Both UPDATE and ON CONFLICT bind a list of (exact field name, value) pairs.
-- Abstract over SQL expressions, parameter binding and storage.
namespace PgUpdateTargets

-- A check against other positions, independent of the forward hash-set scan.
def accepts {α : Type} : List (String × α) → Bool
  | [] => true
  | (name, _) :: rest => if name ∈ rest.map Prod.fst then false else accepts rest

theorem exact_targets {α : Type} (assignments : List (String × α)) :
    accepts assignments = true ↔ (assignments.map Prod.fst).Nodup := by
  induction assignments with
  | nil => simp [accepts]
  | cons pair rest ih =>
    obtain ⟨name, value⟩ := pair
    by_cases h : name ∈ rest.map Prod.fst
    · simp only [accepts, if_pos h, List.map_cons, List.nodup_cons, h]
      simp
    · simp only [accepts, if_neg h, List.map_cons, List.nodup_cons, h]
      simpa using ih

-- The whole statement is gated, not each row separately.
def dispatch {α β : Type} (assignments : List (String × α)) (batch : List β) :=
  if accepts assignments then batch else []

theorem no_prefix {α β : Type} (assignments : List (String × α)) (batch : List β)
    (repeated : ¬ (assignments.map Prod.fst).Nodup) : dispatch assignments batch = [] := by
  simp [dispatch, exact_targets, repeated]

end PgUpdateTargets
