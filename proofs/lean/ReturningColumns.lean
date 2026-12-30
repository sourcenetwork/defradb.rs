/-!
A PostgreSQL client asks which columns a write will return, or issues the write itself.
The listener must never dispatch a write or report a partial row with an unbound name, even on conflict.
It must never split a quoted identifier, refuse a real document ID, or confuse a missing column with a syntax error.

Rust: crates/database/pg-compat/src/handler/mod.rs
`validate_returning`, `returning_collection`
Rust: crates/database/pg-compat/src/handler/protocol.rs
`build_field_infos_for_describe`
Rust: crates/database/pg-compat/src/bridge/dml.rs
`translate_returning`
-/
namespace ReturningColumns -- PostgreSQL result binding.

-- One bit per requested identifier: a real column or the system DocID.
inductive Column where -- Classify a name in the requested result list.
  | stored | docID | absent -- A field, the system ID, or an unbound name.
  deriving DecidableEq -- The three cases can be distinguished.

def known : Column → Bool -- Only identifiers on this table can be returned.
  | .absent => false -- A missing identifier is not a column.
  | _ => true -- Both stored fields and the system ID are valid.

def dispatch (fields : List Column) (existing : List Nat) (write : Nat) := -- Keep the old rows or append the new row.
  if fields.all known then existing ++ [write] else existing -- Every name must resolve before dispatch.

-- One unresolved RETURNING column prevents the write.
theorem rejected (before after : List Column) (existing : List Nat) (write : Nat) : -- An unknown name can occur anywhere in the list.
    dispatch (before ++ .absent :: after) existing write = existing := by -- Neither its neighbors nor the proposed write change the old rows.
  simp [dispatch, List.all_append, known] -- One absent field makes the whole list fail validation.

-- A fully bound result list allows the write.
theorem admitted (fields : List Column) (existing : List Nat) (write : Nat) -- Take any list of real target fields.
    (bound : ∀ c ∈ fields, c ≠ .absent) : dispatch fields existing write = existing ++ [write] := by -- If all names bind, exactly one write is appended.
  have valid : fields.all known = true := by -- First show that validation succeeds.
    apply List.all_eq_true.mpr -- Check the names one by one.
    intro c h -- Consider a particular requested column.
    specialize bound c h -- Its membership rules out an unbound identifier.
    cases c <;> simp_all [known] -- The two remaining kinds are both legal.
  simp [dispatch, valid] -- The valid list reaches the write branch.

end ReturningColumns -- Unknown result columns stop a write before dispatch.
