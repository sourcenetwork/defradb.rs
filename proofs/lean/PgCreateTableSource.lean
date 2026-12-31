/-!
A PostgreSQL client asks to make a table from a query.
The bridge cannot populate it, so it must not create an empty replacement.
An ordinary typed definition without a query still creates an empty table.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`
-/
namespace PgCreateTableSource -- A PostgreSQL client asks to make a table from a query.

inductive Plan where -- The client sees one of three translation outcomes.
  | source -- This request depends on an unsupported source query.
  | missing -- An ordinary table needs a column.
  | create -- Only an ordinary definition can reach schema creation.

def plan (query fields : Bool) : Plan := -- Distinguish query presence from an explicit column list.
  if query then .source else if fields then .create else .missing -- Check the source first.

-- Neither inferred nor typed columns may conceal a source query.
theorem denied (fields : Bool) : plan true fields = .source := by -- Every source is unsupported.
  rfl -- The column test is unreachable.

-- A translation may create a table only for a plain definition with fields.
theorem created (query fields : Bool) : plan query fields = .create ↔ query = false ∧ fields = true := by -- Cover both directions.
  cases query <;> cases fields <;> simp [plan] -- Check all four shapes.

end PgCreateTableSource -- Only plain typed definitions reach table creation.
