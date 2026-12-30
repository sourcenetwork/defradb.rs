/-!
A SQL client deletes selected rows from a named table, sometimes with an alias.
An unquoted ONLY modifier must never dispatch a deletion against the word ONLY, even in mixed case.
A quoted table named ONLY must never be refused as a modifier, nor may ordinary aliases or predicates change the target or filter.

Rust: crates/database/pg-compat/src/bridge/dml.rs
`translate_delete`
-/
namespace PgDeleteOnly -- A SQL client deletes selected rows from a named table, sometimes with an alias.

def translate (keyword quoted : Bool) (table predicate : Nat) : Option (Nat × Nat) := -- Keep the requested target and filter together.
  if keyword && !quoted then none else some (table, predicate) -- Decline a modifier rather than using it as a name.

-- Case folding identifies the bare keyword before forming a mutation.
theorem modifier (table predicate : Nat) : translate true false table predicate = none := rfl -- A modifier never becomes a target.

-- Quoting the word makes it a real relation name.
theorem literal (table predicate : Nat) : translate true true table predicate = some (table, predicate) := rfl -- Do not erase the requested filter.

-- An ordinary name retains its target and predicate whether quoted or not.
theorem ordinary (q : Bool) (t p : Nat) : translate false q t p = some (t, p) := rfl -- An alias is not a replacement target.

end PgDeleteOnly -- Unsupported DELETE modifiers cannot change the target table.
