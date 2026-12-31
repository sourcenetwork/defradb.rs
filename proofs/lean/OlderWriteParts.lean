-- Rust: crates/database/db/src/collection/value.rs prepare_document_value, merge_local_document_value
-- Rust: crates/database/db/src/collection/index.rs update_with_indexes_parts
namespace OlderWriteParts

-- One slot per field name. None is absent, not a stored clear. A part
-- includes its version-local identity and its complete CRDT state.
structure Part where
  id : Nat
  priority : Nat
  bytes : List UInt8

abbrev Parts := String → Option Part

-- The writing schema owns every name it declares, even if its new part
-- is absent. Only partial writes may take other names from the old value.
def assemble (patch : Bool) (declared : String → Bool) (old built : Parts) : Parts :=
  fun name => if patch && !declared name then old name else built name

theorem carry (declared : String → Bool) (old built : Parts) (name : String)
    (hidden : declared name = false) :
    assemble true declared old built name = old name := by
  simp [assemble, hidden]

theorem repeated (a b : String → Bool) (old first second : Parts) (name : String)
    (ha : a name = false) (hb : b name = false) :
    assemble true b (assemble true a old first) second name = old name := by
  rw [carry _ _ _ _ hb, carry _ _ _ _ ha]

theorem declared_wins (patch : Bool) (declared : String → Bool) (old built : Parts)
    (name : String) (known : declared name = true) :
    assemble patch declared old built name = built name := by
  simp [assemble, known]

theorem replacement (declared : String → Bool) (old built : Parts) :
    assemble false declared old built = built := rfl

end OlderWriteParts
