/-!
A driver closes a prepared statement while portals are still bound to it.
Only its own portals and their pending row counts must disappear before the reply.
A reused statement name must never take an older statement's remaining rows.

Rust: crates/database/pg-compat/src/wire/connection.rs
`remember_binding`, `forget_binding`, `clear_bindings`, `close_statement_portals`
Rust: crates/database/pg-compat/src/wire/process.rs
`dispatch`
-/
namespace StatementPortalClose -- A statement is one preparation, not its reusable name.

abbrev Binding := Nat × Nat -- Each portal has a preparation number and a saved row count.

def close (target : Option Nat) (live : List Binding) : List Binding := -- Visit the live portals.
  live.filter fun b => decide (some b.1 ≠ target) -- Keep a portal exactly when its owner survives.

-- No portal or saved count for the closed preparation can still be used.
theorem retired (s rows : Nat) (live : List Binding) : -- Choose any suspended or fresh portal.
    (s, rows) ∉ close (some s) live := by -- Closing its owner removes it.
  simp [close] -- The matching owner fails the filter.

-- A different preparation keeps the same row count even when the SQL names coincide.
theorem retained (s owner rows : Nat) (h : owner ≠ s) (live : List Binding) : -- Compare distinct owners.
    (owner, rows) ∈ close (some s) live ↔ (owner, rows) ∈ live := by -- Neither lose nor invent a portal.
  simp [close, h] -- Every entry for the other owner survives.

-- Closing a missing statement is harmless, including after a repeated Close.
theorem missing (live : List Binding) : close none live = live := by -- Every portal has an owner.
  simp [close] -- No actual preparation matches a missing target.

end StatementPortalClose -- Portal and counter lifetimes agree.
