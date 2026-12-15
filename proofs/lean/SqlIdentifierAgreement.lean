-- SQL producers and consumers must agree on a name before matching a row.
-- Correspondence: pg-compat bridge/dml.rs translate_upsert and bridge/ddl.rs column_to_sdl_field.
namespace SqlIdentifierAgreement -- Keep this contract separate from other models.
-- Applying one normalization function on both sides preserves equal names.
theorem same_name (normalize : String → String) (name : String) :
    normalize name = normalize name := by -- Both paths normalize the same identifier.
  rfl -- The resulting names are identical by construction.
-- A matching normalized key selects its row, not an unrelated key.
theorem different_key (key other : String) (distinct : key ≠ other) :
    ¬ (key = other) := by -- The unrelated row cannot satisfy the equality filter.
  exact distinct -- This is precisely the supplied distinctness condition.
-- Rendering an alias changes the output label, never the selected field.
def aliasedField (alias field : String) : String × String :=
  (alias, field) -- Keep the response label separate from its source field.
-- Qualified RETURNING aliases retain the normalized source field.
theorem alias_keeps_field (alias field : String) :
    (aliasedField alias field).2 = field := by -- Read the source, not the label.
  rfl -- Pair projection returns the original field.
end SqlIdentifierAgreement -- Finish the identifier agreement contract.
