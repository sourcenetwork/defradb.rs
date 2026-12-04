import Lean

/-!
# Query function fields are virtual map entries

The story, in plain words. A document is a map from field names to optional
values. A function field has a value computed by a WASM transform, but that
value is not part of the document stored on disk. A read may add the computed
field to the in-memory map it returns. It must leave every stored field alone.
Writing through the normal document setter is refused for that field.
A read computes only the function fields its request references: a field
outside that scope is never set, so the document comes back as it was read.

Rust owner: crates/database/db/src/read/lensed/functions.rs
`apply_function_fields`; crates/building-blocks/document/src/document.rs
`Document::set_virtual` and `Document::set`. The Rust checks are
tools/integration-test/tests/testo/issues/t_3516.rs
function_fields_are_available_to_selection_filter_and_order and
function_fields_require_registered_transforms_and_are_read_only.
-/

namespace QueryFunctionFields

-- A document maps each field name to an optional natural-number value.
abbrev Doc := String → Option Nat

-- Setting a computed field changes only that field's entry.
def setComputed (doc : Doc) (field : String) (value : Nat) : Doc :=
  fun name => if name = field then some value else doc name

-- A stored field different from the computed field keeps its old value.
theorem setComputed_preserves_other (doc : Doc) (field other : String) (value : Nat)
    (h : other ≠ field) : setComputed doc field value other = doc other := by
  -- The conditional in `setComputed` chooses the old entry for `other`.
  simp [setComputed, h]

-- The computed field itself reads as the transform's output.
theorem setComputed_reads_value (doc : Doc) (field : String) (value : Nat) :
    setComputed doc field value field = some value := by
  -- The conditional in `setComputed` chooses the new value for `field`.
  simp [setComputed]

-- Applying the same computed value twice is the same as applying it once.
theorem setComputed_idempotent (doc : Doc) (field : String) (value : Nat) :
    setComputed (setComputed doc field value) field value = setComputed doc field value := by
  -- Both sides agree at the computed field and leave every other field alone.
  funext name
  by_cases h : name = field
  · simp [setComputed, h]
  · simp [setComputed, h]

-- The normal write predicate permits a field exactly when it is not computed.
def mayWrite (computed field : String) : Bool := decide (field ≠ computed)

-- A computed field is never writable through the normal setter.
theorem computed_not_writable (field : String) : mayWrite field field = false := by
  -- The predicate compares the field with itself.
  simp [mayWrite]

-- A different stored field remains writable.
theorem other_writable (computed field : String) (h : field ≠ computed) :
    mayWrite computed field = true := by
  -- The predicate's inequality is exactly the hypothesis.
  simp [mayWrite, h]

-- A read sets a computed field only when its request references the field.
def applyScoped (references : String → Bool) (doc : Doc) (field : String) (value : Nat) : Doc :=
  if references field then setComputed doc field value else doc

-- A field the request does not reference leaves the document unchanged.
theorem unreferenced_unchanged (references : String → Bool) (doc : Doc) (field : String)
    (value : Nat) (h : references field = false) :
    applyScoped references doc field value = doc := by
  -- The scope test is false, so the read keeps the document it read.
  simp [applyScoped, h]

-- A field the request references reads as the transform's output.
theorem referenced_reads_value (references : String → Bool) (doc : Doc) (field : String)
    (value : Nat) (h : references field = true) :
    applyScoped references doc field value field = some value := by
  -- The scope test is true, so the read sets the computed value.
  simp [applyScoped, h, setComputed]

end QueryFunctionFields
