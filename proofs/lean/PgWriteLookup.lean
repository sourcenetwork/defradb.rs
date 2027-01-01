/-!
A SQL client writes a numeric code to a text column.
An unavailable schema must not turn the requested text into an untyped number.
Distinguish lookup failure from absence before dispatch, and keep table-free queries independent.

Rust: crates/database/pg-compat/src/handler/execute.rs
`translate_sql`, `field_types_for`
Rust: crates/database/pg-compat/src/handler/mod.rs
`require_collection`, `session_collections`
Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
`translate_set_arm`, `handle_set_operation`
-/
namespace PgWriteLookup -- A SQL client writes a numeric code to a text column.

inductive Lookup where -- The provider can describe a relation or explain why it cannot.
  | text -- The code is stored as text.
  | absent -- No such table exists.
  | failed -- The provider could not answer.

def dispatch (schema : Lookup) (digits : String) : Except String String := -- Only a successful lookup can supply a typed operand.
  match schema with -- Never turn errors into an optional hint.
  | .text => .ok ("\"" ++ digits ++ "\"") -- Quote the numeric code as text.
  | .absent => .error "42P01" -- Indicate an undefined relation.
  | .failed => .error "XX000" -- Propagate the provider failure.

-- A failed or absent lookup cannot reach the executor with an untyped operand.
theorem ready (s : Lookup) (digits sent : String) (h : dispatch s digits = .ok sent) : -- Consider every dispatch that reached the executor.
    s = .text ∧ sent = "\"" ++ digits ++ "\"" := by -- Successful writes have a schema and a text operand.
  cases s <;> simp [dispatch] at h ⊢ -- Exclude both errors by constructor discrimination.
  exact h.symm -- The successful branch supplies the exact quoted value.

-- Absence and failure give different diagnostics for the same input.
theorem diagnostics (digits : String) : dispatch .absent digits ≠ dispatch .failed digits := by -- No missing hint erases the difference.
  simp [dispatch] -- The SQLSTATE strings differ.

end PgWriteLookup -- Only a resolved collection can supply operands for typed translation.
