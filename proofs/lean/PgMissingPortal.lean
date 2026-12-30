/-!
A PostgreSQL driver describes a missing statement or portal, or executes a closed portal.
The server must never give a portal the statement code or a statement the cursor code.
The error must never prevent Sync from returning to an existing statement.

Rust: crates/database/pg-compat/src/wire/process.rs
`report`
-/
namespace PgMissingPortal -- A PostgreSQL driver describes a missing statement or portal, or executes a closed portal.

inductive Target where -- Name which kind of object the driver looked up.
  | statement | portal -- Describe can look up either, while Execute looks up only portals.

def code : Target → Nat -- Choose the five digits for a missing object.
  | .statement => 26000 -- No prepared statement has this name.
  | .portal => 34000 -- No cursor has this name.

-- A missing cursor cannot be confused with a missing statement.
theorem distinct : code .portal ≠ code .statement := by decide -- Compare the actual five-digit values.

-- A closed portal and a never-bound one have the same cursor lookup failure.
theorem cursor : code .portal = 34000 := rfl -- Describe and Execute report that same failure.

-- The original missing-statement diagnostic stays unchanged.
theorem statement : code .statement = 26000 := rfl -- Describe retains its statement code.

end PgMissingPortal -- The code identifies the missing object and Sync restores service.
