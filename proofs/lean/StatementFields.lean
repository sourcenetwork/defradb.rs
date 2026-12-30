/-!
A client prepares an insert with or without an input parameter.
It needs every parameter type before binding, but no result columns unless the insert returns values.
A bound portal reports the same result shape without repeating the parameter types.

Rust: crates/database/pg-compat/src/handler/protocol.rs
`on_describe`, `do_describe_statement`
-/
namespace StatementFields -- A client prepares an insert with or without an input parameter.

-- The first reply lists input types, and the second says whether the client should expect fields.
def reply (inputs fields : List Nat) : List Nat × Bool := -- Numbers stand for type identifiers.
  (inputs, !fields.isEmpty) -- Keep the input order and inspect only the output list.

-- Adding a placeholder to an ordinary command cannot create a result set.
theorem command (inputs : List Nat) : reply inputs [] = (inputs, false) := by -- Any input types are allowed.
  rfl -- There is no output field.

-- A returning command advertises fields even before the client binds values.
theorem returning (inputs rest : List Nat) (first : Nat) : -- At least one result field exists.
    reply inputs (first :: rest) = (inputs, true) := by -- Keep all parameter types as well.
  rfl -- The first field is enough to distinguish a row shape.

end StatementFields -- Only statement descriptions start with input types; fields decide whether rows are described.
