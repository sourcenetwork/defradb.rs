/-!
A migration client asks the database for the available columns.
A missing collection can be skipped, but a failed read must abort the answer.
Never let a partial schema look like a successful discovery.

Rust: crates/database/pg-compat/src/handler/catalog.rs
`handle_catalog_plan`, `info_schema_column_rows`
-/
namespace PgColumnLookup -- A migration client asks the database for the available columns.

inductive Lookup where -- A listed collection has three possible outcomes.
  | found (column : Nat) -- A present collection contributes its column.
  | gone -- A vanished collection contributes no rows.
  | failed -- A failed read prevents publication.

def discover : List Lookup → Option (List Nat) -- Absence of a result denotes an error, not an empty catalog.
  | [] => some [] -- A successful empty catalog has no columns.
  | .failed :: _ => none -- A read failure rejects the whole request.
  | .gone :: rest => discover rest -- Only a proven absence can be skipped.
  | .found c :: rest => (discover rest).map (c :: ·) -- Release the prefix only when the rest succeeded.

-- Failure anywhere prevents the client from receiving a partial list.
theorem atomic (earlier later : List Lookup) : -- The order of successful and failed reads does not matter.
    discover (earlier ++ .failed :: later) = none := by -- There is no successful prefix response.
  induction earlier with -- Consider every possible earlier lookup.
  | nil => rfl -- The first failed lookup ends discovery.
  | cons h t ih => cases h <;> simp [discover, ih] -- Earlier columns cannot convert failure to success.

-- A missing name does not hide available columns on either side.
theorem missing (a b : Nat) : discover [.found a, .gone, .found b] = some [a, b] := by -- Both available columns survive.
  rfl -- The vanished collection emits no row.

end PgColumnLookup -- Only complete column discovery can return rows.
