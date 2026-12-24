/-!
A replicator stores one search record for each tag and document. A caller
removes an index and later creates one under the same name. Both operations
must clear exactly that collection and field, even when the replicator does
not hold the documents. A field with a longer name must keep its matches.

Rust: crates/engine/storage/src/keys/datastore/misc.rs, DatastoreSE::index_prefix;
crates/database/db/src/collection/encrypted_index.rs, DB::rewrite_definition_in;
crates/database/db/src/collection/ops/mod.rs, delete_prefix.
-/
namespace EncryptedIndexLifecycle

-- Model the slash-delimited components of the key, not a partial field name.
-- Collection IDs and GraphQL field names contain no slash.
def scope (collection field : String) : List String :=
  ["se", collection, field] -- The final separator completes the field component.

-- The tag and document can be anything; neither decides which index owns a row.
def row (collection field tag doc : String) : List String :=
  scope collection field ++ [tag, doc] -- Append the two remaining components.

-- The validated sweep removes each key whose leading components match.
def sweep (keys : List (List String)) (collection field : String) : List (List String) :=
  keys.filter fun key => key.take 3 != scope collection field -- Keep all other keys.

-- No match survives the sweep of its own index, regardless of tag or document.
theorem cleared (keys : List (List String)) (c f tag doc : String) :
    row c f tag doc ∉ sweep keys c f := by
  simp [sweep, row, scope] -- Taking three components always recovers this index.

-- Every match of another field or collection survives exactly as it was.
theorem preserved (keys : List (List String)) (c f otherC otherF tag doc : String)
    (different : otherC ≠ c ∨ otherF ≠ f) :
    row otherC otherF tag doc ∈ sweep keys c f ↔ row otherC otherF tag doc ∈ keys := by
  cases different with -- Either component is enough to keep the row.
  | inl hc => simp [sweep, row, scope, hc] -- Different collection.
  | inr hf => simp [sweep, row, scope, hf] -- Different field, even if names overlap.

-- A second sweep at creation also clears rows arriving after deletion.
theorem fresh (keys late : List (List String)) (c f tag doc : String) :
    row c f tag doc ∉ sweep (sweep keys c f ++ late) c f := by
  exact cleared _ c f tag doc -- The new sweep sees the whole current set.

end EncryptedIndexLifecycle
