-- JSON Patch assigns values in order, then the root reads the final version value.
-- Copy and move use the engine's value, never an unused operation member.
-- Rust: crates/database/db/src/definition/patch/docid_bitmap.rs track, apply_docid_bitmap_to_every_version.
namespace DocIDBitmapPatch
-- Applying a list of assignments keeps the last assigned value.
def finalValue (initial : Bool) (writes : List Bool) : Bool :=
  writes.foldl (fun _ value => value) initial
-- Two writes to one version are ordered, not a disagreement between versions.
theorem last_write_wins (initial first last : Bool) :
    finalValue initial [first, last] = last := rfl
-- A whole-version restoration wins over an earlier leaf assignment.
theorem whole_version_restores (initial : Bool) :
    finalValue initial [!initial, initial] = initial := rfl
-- An unused value on a copy or move does not participate in its result.
def copied (engineValue : Bool) (_unused : Option Bool) : Bool := engineValue
-- Changing an unused operation member never changes the copied flag.
theorem unused_value_is_ignored (value : Bool) (extra : Option Bool) :
    copied value extra = value := rfl
-- Two explicitly affected versions disagree only when their final values differ.
def disagree (left right : Bool) : Bool := left != right
-- Matching final values are never a conflict, regardless of their earlier writes.
theorem matching_final_values_agree (value : Bool) :
    disagree value value = false := by simp [disagree]
-- A move that clears the flag clears the built marker independently of its destination.
def markerAfter (affected enabled built : Bool) : Bool :=
  if affected && !enabled then false else built
-- Moving the flag away cannot leave an old built marker available for re-enable.
theorem moved_source_invalidates (built : Bool) :
    markerAfter true false built = false := rfl
end DocIDBitmapPatch
