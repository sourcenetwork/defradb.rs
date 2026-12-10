/-!
A version index belongs to its decoded definition's collection. A missing
definition or a different collection proves an orphan; unreadable bytes do
not. Replacing a placeholder changes the definition and drops only its old
collection's index. This models the decisions in db's definition/loader.rs,
collection/ops/create.rs and merge/merge_handler/definition.rs.
-/
namespace CollectionVersionRepair
-- The four possible outcomes of looking up the indexed definition.
inductive Definition where
  -- No definition is stored under this version ID.
  | missing
  -- Stored bytes cannot be decoded, so ownership is unknown.
  | unreadable
  -- A decoded definition names the collection that owns it.
  | present (collection : Nat)
  deriving DecidableEq
-- Deletion requires positive evidence of absence or a collection mismatch.
def orphan (indexed : Nat) : Definition → Bool
  | .missing => true
  | .unreadable => false
  | .present owner => owner != indexed
-- Missing definitions leave removable index entries.
theorem missing_removed (indexed : Nat) : orphan indexed .missing = true := by
  rfl
-- Unknown ownership is preserved rather than guessed.
theorem unreadable_kept (indexed : Nat) : orphan indexed .unreadable = false := by
  rfl
-- A matching real definition or live placeholder keeps its entry.
theorem matching_kept (indexed : Nat) : orphan indexed (.present indexed) = false := by
  simp [orphan]
-- A decoded mismatch is sufficient to remove the stale index.
theorem mismatch_removed (indexed owner : Nat) (different : owner ≠ indexed) :
    orphan indexed (.present owner) = true := by
  simp [orphan, different]
-- The old index is removed only when the definition was a placeholder elsewhere.
def replaceIndex (placeholder : Bool) (oldOwner newOwner : Nat) : Bool :=
  placeholder && oldOwner != newOwner
-- Replacing a placeholder from another collection removes its stale index.
theorem placeholder_removed (oldOwner newOwner : Nat) (different : oldOwner ≠ newOwner) :
    replaceIndex true oldOwner newOwner = true := by
  simp [replaceIndex, different]
-- An index already under the new collection is not deleted.
theorem matching_index_kept (owner : Nat) : replaceIndex true owner owner = false := by
  simp [replaceIndex]
end CollectionVersionRepair
