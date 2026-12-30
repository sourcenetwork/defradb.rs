/-!
A PostgreSQL client pauses a named portal after one row and sends Sync.
An open transaction must keep the next row and the write count together.
After Close or transaction end, Execute must never return an old row.

Rust: crates/database/pg-compat/src/wire/process.rs
`dispatch`
-/
namespace PortalSync -- A PostgreSQL client pauses a named portal after one row and sends Sync.

inductive Boundary where -- A reader pauses after the first row.
  | syncOpen | syncIdle | close | commit | rollback -- Only an open transaction can continue.

def retain (event : Boundary) (page : List Nat × Nat) : Option (List Nat × Nat) := -- Store the unread rows and count together.
  match event with -- Apply the next protocol boundary.
  | .syncOpen => some page -- ReadyForQuery T does not finish the transaction.
  | _ => none -- A closed binding cannot emit stale data.

-- An open transaction resumes exactly where it paused, with every earlier row counted.
theorem resume (rows : List Nat) (count : Nat) : -- Allow any number of earlier pages.
    retain .syncOpen (rows, count) = some (rows, count) := by -- Neither rewind nor reset the count.
  rfl -- Sync leaves both pieces intact.

-- After Close or a transaction boundary no earlier row can escape.
theorem release (event : Boundary) (ended : event ≠ .syncOpen) (page : List Nat × Nat) : -- Include an implicit Sync.
    retain event page = none := by -- Executing again must fail.
  cases event <;> first | rfl | exact False.elim (ended rfl) -- Only the open case contradicts the premise.

end PortalSync -- Only Sync inside a live transaction preserves a suspended portal.
