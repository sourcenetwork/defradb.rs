/-! A schema patch may change an existing field's name, kind, or CRDT type
only on a new collection version with a lens migration. A rename keeps the
field's identity, and an index names its fields by name, so the new version
carries each index over the old name to the new one; an index over a field the
patch drops is not carried. Other field
properties, a relation field, the `_docID` field, a change that leaves a field
with no name, kind or CRDT type, and a change that makes a nillable field
non-nillable stay refused. This models the classifier
(`ExistingFieldMutation::requires_lens` and `refusal`) in
`crates/foundation/schema/src/definition_validation/field_mutation.rs`;
`SchemaFieldMigration.tla` models the version and lens gate in
`crates/database/db/src/definition/patch/store.rs`. -/
namespace SchemaFieldMutation

-- A property the patch changed on one existing field.
inductive Property where
  | name
  | kind
  | crdtType
  | defaultValue
  | size
  | immutable
  | relationName
  | isPrimary
  | policyRelation
  deriving DecidableEq, Repr

-- The facts the classifier needs for one changed field.
structure Change where
  -- The properties the patch changed.
  properties : List Property
  -- Whether either the old or new field is a relation.
  relation : Bool
  -- Whether the field was `_docID`.
  docId : Bool
  -- Whether the new field name is empty.
  emptyName : Bool
  -- Whether the new kind is the missing `None` kind.
  kindNone : Bool
  -- Whether the new CRDT type is missing `None`.
  crdtNone : Bool
  -- Whether a nillable kind became a non-nillable one.
  dropsNillability : Bool
  deriving DecidableEq, Repr

-- Only these properties have a supported migration path.
def supportedProperty : Property -> Bool
  | .name => true
  | .kind => true
  | .crdtType => true
  | _ => false

-- A change is a supported migration exactly when it changes at least one
-- property, is not relational, is not `_docID`, keeps a nonempty name, keeps a
-- kind and CRDT type, and touches only the three supported properties.
def supported (change : Change) : Bool :=
  change.properties ≠ [] &&
    !change.relation &&
    !change.docId &&
    !change.emptyName &&
    !change.kindNone &&
    !change.crdtNone &&
    change.properties.all supportedProperty

-- A supported change that keeps the field nillable requires a lens migration.
def requiresLens (change : Change) : Bool :=
  supported change && !change.dropsNillability

-- Every other nonempty change is refused.
def refused (change : Change) : Bool :=
  !requiresLens change && change.properties ≠ []

-- Promise: a change that requires a lens touches only the name, kind and CRDT
-- type, on a non-relation field other than `_docID`, and keeps it nillable.
theorem requires_lens_is_narrow (c : Change) (h : requiresLens c = true) :
    -- Only supported properties, and none of the refused shapes.
    c.properties.all supportedProperty = true ∧ c.relation = false ∧ c.docId = false ∧
      c.dropsNillability = false := by
  -- Unfold to the conjunction of the guards.
  simp only [requiresLens, supported, Bool.and_eq_true, Bool.not_eq_true'] at h
  -- Read each guard off its place in the conjunction.
  obtain ⟨⟨⟨⟨⟨⟨⟨_, hr⟩, hd⟩, _⟩, _⟩, _⟩, hall⟩, hn⟩ := h
  -- They are the promise.
  exact ⟨hall, hr, hd, hn⟩

-- Promise: every nonempty change either requires a lens or is refused, never
-- both and never neither.
theorem classified (c : Change) (h : c.properties ≠ []) :
    -- Exactly one of the two.
    (requiresLens c = true ∧ refused c = false) ∨ (requiresLens c = false ∧ refused c = true) := by
  -- Split on the lens answer; the refusal is its negation for a nonempty change.
  cases hl : requiresLens c <;> simp [refused, hl, h]

-- Promise: a change outside the three properties is refused.
theorem other_property_refused (c : Change) (p : Property) (hp : p ∈ c.properties)
    -- The property has no migration path.
    (hs : supportedProperty p = false) :
    -- The change is refused.
    refused c = true := by
  -- The change is nonempty because it holds `p`.
  have hne : c.properties ≠ [] := List.ne_nil_of_mem hp
  -- Not every property is supported, so no lens is required.
  have hall : c.properties.all supportedProperty = false := by
    -- `p` is a counterexample to `all`.
    rw [Bool.eq_false_iff]
    intro hall
    have := List.all_eq_true.mp hall p hp
    simp [hs] at this
  -- So the change falls to the refusal.
  simp [refused, requiresLens, supported, hall, hne]

-- Promise: renaming `_docID` is refused.
theorem docid_refused (c : Change) (hne : c.properties ≠ []) (hd : c.docId = true) :
    -- Refused whatever else it changes.
    refused c = true := by
  -- The `_docID` guard fails the lens path.
  simp [refused, requiresLens, supported, hd, hne]

-- Promise: making a nillable field non-nillable is refused.
theorem drops_nillability_refused (c : Change) (hne : c.properties ≠ [])
    -- The kind change drops nillability.
    (hd : c.dropsNillability = true) :
    -- Refused even with a lens.
    refused c = true := by
  -- The nillability guard fails the lens path.
  simp [refused, requiresLens, hd, hne]

-- How a rename treats one index field reference.
inductive Carry where
  | keeps
  | renames
  deriving DecidableEq, Repr

-- The reference is carried to the new name exactly when the field changed name
-- and no field still uses the old one.
def carried (nameChanged nameStillUsed : Bool) : Carry :=
  if nameChanged && !nameStillUsed then .renames else .keeps

-- Promise: an unchanged name keeps the reference.
theorem unchanged_name_kept (used : Bool) : carried false used = .keeps := by
  simp [carried]

-- Promise: a name still in use keeps the reference. A copy that took the old
-- name is not followed by a by-name rename.
theorem shadowed_name_kept : carried true true = .keeps := by
  simp [carried]

-- Promise: a rename no field shadows carries the reference to the new name.
theorem renamed_carried : carried true false = .renames := by
  simp [carried]

-- Promise: a change with no changed properties is neither migrated nor refused.
theorem unchanged_not_required_or_refused (c : Change) (h : c.properties = []) :
    -- Neither answer.
    requiresLens c = false ∧ refused c = false := by
  -- An empty property list fails both.
  simp [requiresLens, supported, refused, h]

end SchemaFieldMutation
