-- A SET list can mention a normal total before it mentions a counter.
-- Check all destinations before a write: even that first total must stay put
-- when a later destination would increment instead of replacing its value.
-- Rust: crates/database/pg-compat/src/handler/execute.rs set_assignments, assignment_types
namespace PgCounterAssignment -- Only destinations, not predicates or initial INSERT values.

inductive Kind where -- The session resolves these kinds from its own collection schema.
  | register | positive | signed -- A normal field or either counter type.
  deriving DecidableEq -- Compare the resolved kind with the allowed one.

def allowed : List Kind → Bool -- Inspect the complete assignment list.
  | [] => true -- No forbidden destination remains.
  | .register :: rest => allowed rest -- A normal column does not excuse a later counter.
  | _ :: _ => false -- Either kind of counter stops the statement.

-- A statement passes exactly when all its destinations are ordinary fields.
theorem register_only (targets : List Kind) :
    allowed targets = true ↔ ∀ k ∈ targets, k = Kind.register := by
  induction targets with -- Check the next destination and the rest of the batch.
  | nil => simp [allowed] -- An empty list contains no counter.
  | cons k rest ih => cases k <;> simp [allowed, ih] -- Only a register lets the check continue.

def applyBatch {α : Type} (targets : List Kind) (before : α) (dispatch : α → α) : α :=
  if allowed targets then dispatch before else before -- Dispatch everything together or change nothing.

-- The state can include a new row as well as earlier fields in the SET list.
theorem no_increment {α : Type} (targets : List Kind) (before : α) (dispatch : α → α)
    (k : Kind) (member : k ∈ targets) (counter : k ≠ .register) :
    applyBatch targets before dispatch = before := by -- No prefix can leak through the rejection.
  have denied : ¬ allowed targets = true := fun pass => counter ((register_only targets).mp pass k member) -- A pass would make k a register.
  simp [applyBatch, denied] -- The only remaining branch returns the original state.

end PgCounterAssignment -- The transaction and retry are modeled in PgCounterAssignment.tla.
