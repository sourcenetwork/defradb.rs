/-!
A PostgreSQL client can declare columns using short or long type names.
A shorter spelling must never change a field name or type. Text must never become a number.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`sql_type_to_defra`, `column_to_sdl_field`
-/
namespace PgTypeAliases -- A PostgreSQL client can declare columns using short or long type names.

inductive Sql where                                                   -- Include both short and canonical type names.
  | bool | boolean | int2 | smallint | int4 | integer | text         -- Keep an unrelated string control.
inductive Kind where                                                  -- These are the three destination field kinds.
  | flag | number | string                                            -- Integers share the same storage kind.

def field (name : Nat) (t : Sql) : Nat × Kind :=                      -- Carry the column name through translation.
  (name, match t with                                                 -- Choose a field kind from the parsed SQL type.
    | .bool | .boolean => .flag                                       -- Both spellings are logical values.
    | .int2 | .smallint | .int4 | .integer => .number                 -- Both integer widths use Defra integers.
    | .text => .string)                                               -- Plain text remains a string.

-- The short Boolean spelling yields the same named field.
theorem booleans (n : Nat) : field n .bool = field n .boolean := rfl  -- Neither spelling falls through to text.

-- Short integer names preserve both canonical integer mappings.
theorem integers (n : Nat) :                                          -- Check the established alias alongside the new one.
    field n .int2 = field n .smallint ∧ field n .int4 = field n .integer := ⟨rfl, rfl⟩  -- Both pairs agree.

-- Correcting aliases does not reclassify text.
theorem text (n : Nat) : field n .text = (n, .string) := rfl          -- Name and kind stay unchanged.

end PgTypeAliases -- Every short spelling yields the same named field as its long form.
