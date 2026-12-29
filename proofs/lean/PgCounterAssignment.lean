-- Rust: crates/database/pg-compat/src/handler/execute.rs set_assignments, assignment_types
-- Model a resolved list of SQL assignment destinations, not INSERT values
-- or columns used only in the predicate. A rejected patch never dispatches.
namespace PgCounterAssignment

inductive Kind where
  | register | positive | signed
  deriving DecidableEq

def allowed : List Kind → Bool
  | [] => true
  | .register :: rest => allowed rest
  | _ :: _ => false

theorem register_only (targets : List Kind) :
    allowed targets = true ↔ ∀ k ∈ targets, k = Kind.register := by
  induction targets with
  | nil => simp [allowed]
  | cons k rest ih => cases k <;> simp [allowed, ih]

def applyBatch {α : Type} (targets : List Kind) (before : α) (dispatch : α → α) : α :=
  if allowed targets then dispatch before else before

theorem no_increment {α : Type} (targets : List Kind) (before : α) (dispatch : α → α)
    (k : Kind) (member : k ∈ targets) (counter : k ≠ .register) :
    applyBatch targets before dispatch = before := by
  have denied : ¬ allowed targets = true := fun pass => counter ((register_only targets).mp pass k member)
  simp [applyBatch, denied]

end PgCounterAssignment
