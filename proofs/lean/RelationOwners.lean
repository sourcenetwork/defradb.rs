-- Rust: schema/src/relation.rs. A field update can fail; its collection
-- and the remaining work still belong to the caller on either return path.
namespace RelationOwners -- Abstract over the kind of field error.

def finish (fails : Nat → Bool) : List Nat → List Nat -- Visit collection identities in their existing order.
  | [] => [] -- No work remains.
  | id :: rest => id :: (if fails id then rest else finish fails rest) -- Retain the current entry.

-- Every collection stays in the returned map even if an edit fails.
theorem retained (fails : Nat → Bool) (ids : List Nat) : finish fails ids = ids := by -- Use the definition above.
  induction ids with -- Prove the claim for no collections and then for one more.
  | nil => rfl -- An empty map stays empty.
  | cons id rest ih => simp [finish, ih] -- On failure the untouched tail is returned too.

-- A later retry starts with all the original collection identities.
theorem retry (first second : Nat → Bool) (ids : List Nat) : -- Consider both map runs.
    finish second (finish first ids) = ids := by -- Neither pass can remove a collection.
  rw [retained, retained] -- Converting the ordered result back never drops ownership.

end RelationOwners -- The identity list does not model rollback of earlier edits.
