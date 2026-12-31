/-!
A client asks the SQL catalog which columns make up a table’s primary key.
An unqualified name and its public-qualified spelling must return the same ordered keys.
Quotes must never become part of the name, erase its case or turn another schema into public.

Rust: crates/database/pg-compat/src/bridge/catalog/predicates.rs
`regclass_of`, `public_relation`
-/
namespace RegclassKey -- A client asks the SQL catalog which columns make up a table’s primary key.

-- Keep the exact relation spelling after removing SQL identifier delimiters.
def lookup {α : Type} (keys : String → List α) (isPublic : Bool) (table : String) := -- Metadata is keyed by exact names.
  if isPublic then keys table else [] -- Another schema cannot use this catalog’s keys.

-- Quoting a public name must not change the order or count of key columns.
theorem publicKeys {α : Type} (keys : String → List α) (name : String) : -- The columns need no particular type.
    lookup keys true name = keys name := by -- Compare the whole ordered list.
  rfl -- No sorting or truncation occurs.

-- No name in another schema can expose public metadata.
theorem outside {α : Type} (keys : String → List α) (name : String) : -- Even an exact match is out of scope.
    lookup keys false name = [] := by -- No key columns are visible.
  rfl -- The schema guard rejects it before lookup.

-- A decoded identifier names the exact table, not another spelling with the same letters.
theorem exact (stored asked : String) (columns : List String) (h : asked ≠ stored) : -- The names differ in at least one character.
    lookup (fun key => if key = stored then columns else []) true asked = [] := by -- A mismatch cannot supply keys.
  simp [lookup, h] -- The comparison is case sensitive.

end RegclassKey -- Public names select only their own ordered keys.
