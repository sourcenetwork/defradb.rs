/-!
A client asks for a check on a PostgreSQL column or table.
If the bridge cannot enforce that check, it must reject the entire statement.
An earlier foreign key from the same statement must never become active.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`, `translate_alter_table`, `reject_column_check`
-/
namespace PgCheckConstraints -- A client asks for a check on a PostgreSQL column or table.

structure Catalog where -- Observe the table and any delete cascade.
  table : Bool -- Whether the table already exists.
  cascade : Bool -- Whether a delete can remove its children.

def install (old : Catalog) (column table foreignKey : Bool) : Catalog := -- Consider the statement as a whole.
  if column || table then old else ⟨true, old.cascade || foreignKey⟩ -- No partial publication when either check is present.

-- The old table and its foreign keys survive either form of refusal intact.
theorem unchanged (old : Catalog) (column table fk : Bool) (check : column = true ∨ table = true) : -- One check is enough.
    install old column table fk = old := by -- Neither creating nor altering can install an earlier cascade.
  rcases check with h | h <;> simp [install, h] -- Each shape forces refusal.

-- Accepting an ordinary definition still preserves an existing cascade.
theorem retained (present : Bool) : (install ⟨present, true⟩ false false false).cascade = true := by -- A plain field changes no key.
  rfl -- No new check or key was supplied.

end PgCheckConstraints -- A refused statement leaves the schema and keys unchanged.
