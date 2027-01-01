-- A writer changes a name through an older schema that cannot see email.
-- The patch must keep the entire email part, even if another writer cleared it.
-- A schema that owns the field can still clear it, and a full replacement
-- must not bring back fields that the replacement left out.
-- Rust: crates/database/db/src/collection/value.rs prepare_document_value, merge_local_document_value
-- Rust: crates/database/db/src/collection/index.rs update_with_indexes_parts
namespace OlderWriteParts -- Compare each stored field before and after a local write.

-- One slot per field name. None is absent, not a stored clear. A part
-- includes its version-local identity and its complete CRDT state.
structure Part where -- Keeping a value alone would lose its merge history.
  id : Nat -- Identify the field within the version that wrote it.
  priority : Nat -- Keep the ordering information for later merges.
  bytes : List UInt8 -- Preserve the encoded state, including a stored clear.

abbrev Parts := String → Option Part -- An absent slot has no stored state at all.

-- The writing schema owns every name it declares, even if its new part
-- is absent. Only partial writes may take other names from the old value.
def assemble (patch : Bool) (declared : String → Bool) (old built : Parts) : Parts := -- Combine the prior document with the writer's parts.
  fun name => if patch && !declared name then old name else built name -- Copy only names a partial writer cannot see.

theorem carry (declared : String → Bool) (old built : Parts) (name : String) -- A patch preserves a hidden field exactly.
    (hidden : declared name = false) : -- The writing schema has no slot for this name.
    assemble true declared old built name = old name := by -- Compare the complete part, including absence.
  simp [assemble, hidden] -- The hidden name selects the old slot.

theorem repeated (a b : String → Bool) (old first second : Parts) (name : String) -- Two patches can use different schemas.
    (ha : a name = false) (hb : b name = false) : -- Neither writer sees this field.
    assemble true b (assemble true a old first) second name = old name := by -- Both writes together preserve the original part.
  rw [carry _ _ _ _ hb, carry _ _ _ _ ha] -- Undo the second choice of slot, then the first.

theorem declared_wins (patch : Bool) (declared : String → Bool) (old built : Parts) -- The writer controls every declared field.
    (name : String) (known : declared name = true) : -- This field belongs to the writing schema.
    assemble patch declared old built name = built name := by -- Never restore an old value over a deliberate clear.
  simp [assemble, known] -- A declared name cannot select the hidden-field branch.

theorem replacement (declared : String → Bool) (old built : Parts) : -- A full replacement inherits nothing.
    assemble false declared old built = built := rfl -- With patching off, every slot comes from the new document.

end OlderWriteParts -- The argument applies to any field name and any prior set of parts.
