/-!
A PostgreSQL driver declares parameter type identifiers while preparing a new statement.
Parse must never accept an unknown nonzero identifier, even after a known one, or store a refused statement.
It must never reject zero or a recognized identifier, or lose an earlier statement after Sync.

Rust: crates/database/pg-compat/src/wire/process.rs
`dispatch`
-/
namespace PgParameterOid -- A PostgreSQL driver declares parameter type identifiers while preparing a new statement.

inductive Oid where -- Keep the three meanings visible before type resolution.
  | infer | known | unknown -- Zero is deliberately unspecified, not a failed lookup.

def valid : Oid → Bool -- Decide whether one declared type can be passed to the parser.
  | .infer | .known => true -- Neither a known type nor inference is an error.
  | .unknown => false -- Unknown nonzero identifiers must be reported.

def prepare (first second : Oid) : Bool × Bool := -- Record ParseComplete and publication together.
  if valid first && valid second then (true, true) else (false, false) -- Publish only on success.

-- Both zero and known identifiers are legitimate declarations.
theorem accepted : prepare .infer .known = (true, true) := rfl -- Neither declaration needs a replacement.

-- No other parameter can hide a bad first declaration.
theorem first_bad (other : Oid) : prepare .unknown other = (false, false) := rfl -- The first failure stops publication.

-- Checking only the first parameter would miss a later unknown identifier.
theorem later_bad (other : Oid) : prepare other .unknown = (false, false) := by -- Inspect all possible first entries.
  cases other <;> rfl -- Every case ends without ParseComplete or a stored statement.

end PgParameterOid -- Valid declarations prepare; unknown ones never create a statement.
