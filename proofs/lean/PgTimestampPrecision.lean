/-!
A client asks the database to round a timestamp to a specified precision.
The storage type does not enforce that promise, including for zero digits.
The client must not see a new table on refusal or lose unqualified timestamps.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`
-/
namespace PgTimestampPrecision -- A client asks the database to round a timestamp to a specified precision.

def supported (digits : Option Nat) : Bool := -- Absence and zero are different declarations.
  digits.isNone -- Storage has no scale modifier.

def publish (columns : List (Option Nat)) : Bool := -- Every timestamp in the declaration must be representable.
  columns.all supported -- One refusal prevents the entire table.

-- A bad column cannot hide behind a supported prefix.
theorem refuse (earlier later : List (Option Nat)) (p : Nat) : -- Quantify over the position and the precision.
    publish (earlier ++ some p :: later) = false := by -- No resulting table can ignore that bound.
  simp [publish, supported] -- The offending column makes the conjunction false.

-- Adding another unqualified timestamp changes no decision.
theorem plain (columns : List (Option Nat)) : -- Unqualified declarations keep their old behavior.
    publish (none :: columns) = publish columns := by -- No implied rounding is introduced.
  simp [publish, supported] -- The head contributes true.

end PgTimestampPrecision -- Refuse explicit timestamp precision before any table is created.
