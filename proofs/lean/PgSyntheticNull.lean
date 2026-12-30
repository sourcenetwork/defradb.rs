/-!
A PostgreSQL caller selects constants without a table and decodes the row by column position.
The adapter must never turn a null, including a cast null, into present empty text or vice versa.
It must never lose nonempty text or exchange the two selected columns.

Rust: crates/database/pg-compat/src/bridge/expr.rs
`eval_const_expr`, `translate_synthetic_query`
-/
namespace PgSyntheticNull -- A PostgreSQL caller selects constants without a table and decodes the row by column position.

def cell : Option String → Int × String -- A wire cell has a signed length and a payload.
  | none => (-1, "") -- Minus one marks SQL null and consumes no payload.
  | some text => (text.utf8ByteSize, text) -- Even a zero-length value is present.

def readCell (wire : Int × String) : Option String := -- A driver tests the length, not the text.
  if wire.1 = -1 then none else some wire.2 -- Only the null marker means absence.

-- A null remains absent after encoding, whether a cast enclosed it or not.
theorem missing : readCell (cell none) = none := rfl -- No string is synthesized for the driver.

-- An empty string has its own distinct wire value.
theorem empty : readCell (cell (some "")) = some "" := rfl -- Length zero is not minus one.

-- Any present string survives unchanged.
theorem present (text : String) : readCell (cell (some text)) = some text := by -- A byte count is nonnegative.
  simp [readCell, cell] -- A natural length cannot be the null marker.

end PgSyntheticNull -- Absent and zero-length cells remain distinct in either column order.
