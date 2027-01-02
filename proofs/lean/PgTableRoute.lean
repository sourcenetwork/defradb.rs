/-!
A client creates a table and later selects its rows.
The table name can be quoted or qualified. A successful declaration must
never send a document lookup to GraphQL introspection.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`
-/
namespace PgTableRoute -- A client creates a table and later selects its rows.

inductive Name where -- Classify the final identifier after SQL quoting is removed.
  | schema | typeInfo | typeName | document (key : Nat) -- Keep all ordinary names distinct.

def routes : Name → Bool -- Does a row query on this root enter introspection?
  | .document _ => false -- An ordinary document has its own data path.
  | _ => true -- The other three roots return metadata.

def create : Name → Option Nat -- Only a document name may reach the schema manager.
  | .schema | .typeInfo | .typeName => none -- Stop before publication.
  | .document key => some key -- Keep the actual collection identifier.

-- Creation is possible precisely for roots which select documents.
theorem readable (name : Name) : (create name).isSome = !routes name := by -- Compare both routing decisions.
  cases name <;> rfl -- Check all three reserved roots and every other identifier.

-- The bridge never renames an accepted collection.
theorem intact (key : Nat) : create (.document key) = some key := by -- Keep its lookup key for later SELECTs.
  rfl -- Its ordinary root passes through unchanged.

end PgTableRoute -- Only a document name reaches creation; exact introspection roots leave no keys.
