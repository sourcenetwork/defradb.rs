/-!
A PostgreSQL driver switches between a simple Query and a prepared statement.
The accepted Query must never leave the old unnamed statement available, even on empty input or error.
It must never discard a named statement or prevent a fresh unnamed Parse after Sync.

Rust: crates/database/pg-compat/src/wire/process.rs
`dispatch`
-/
namespace PgSimpleQueryReset -- A PostgreSQL driver switches between a simple Query and a prepared statement.

inductive Query where -- The wire accepts any one of the three simple Query outcomes.
  | ok | empty | failed -- Even a rejected SQL string was received as a Query.

def accept (_ : Query) (named : Nat) (_ : Option Nat) : Nat × Option Nat := -- Retain the two distinct slots.
  (named, none) -- Clear the unnamed value before deciding how the SQL ends.

def reparse (slots : Nat × Option Nat) (fresh : Nat) := (slots.1, some fresh) -- Reuse just the unnamed slot.

-- No old unnamed statement is visible to Bind after a simple Query.
theorem cleared (q : Query) (n u : Nat) : (accept q n (some u)).2 = none := rfl -- Every outcome has the same effect.

-- Named statements are not affected by the switch in protocol.
theorem named (q : Query) (n u : Nat) : (accept q n (some u)).1 = n := rfl -- The named slot is separate.

-- After Sync, a fresh Parse installs exactly the new query.
theorem fresh (q : Query) (n u v : Nat) : reparse (accept q n (some u)) v = (n, some v) := rfl -- The old query cannot reappear.

end PgSimpleQueryReset -- Only the unnamed statement expires and a new Parse works after Sync.
