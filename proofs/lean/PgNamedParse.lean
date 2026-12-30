/-!
A PostgreSQL driver parses a replacement while a statement may still have a name.
A duplicate named Parse must never succeed or change the value returned after Sync.
A closed name or the unnamed slot must never be prevented from accepting a replacement.

Rust: crates/database/pg-compat/src/wire/process.rs
`dispatch`
-/
namespace PgNamedParse -- A PostgreSQL driver parses a replacement while a statement may still have a name.

def parse (named occupied : Bool) (old fresh : Nat) : Bool × Nat := -- Observe acceptance and the value bound next.
  if named && occupied then (false, old) else (true, fresh) -- A live name protects its statement until Close.

-- Failed Parse preserves the value seen by the next Bind.
theorem duplicate (old fresh : Nat) : parse true true old fresh = (false, old) := rfl -- Reject without mutation.

-- Closing the previous statement makes the name reusable.
theorem reusable (old fresh : Nat) : parse true false old fresh = (true, fresh) := rfl -- There is no longer a conflict.

-- A new unnamed statement always replaces the existing unnamed one.
theorem unnamed (occupied : Bool) (old fresh : Nat) : parse false occupied old fresh = (true, fresh) := rfl -- No name is reserved.

end PgNamedParse -- A failed Parse leaves the original named statement usable.
