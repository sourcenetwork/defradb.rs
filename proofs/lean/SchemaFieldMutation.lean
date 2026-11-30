/-! A schema patch may change an existing field's name, kind, or CRDT type
only on a new collection version with a lens migration. Other field properties
stay refused. This models the classifier in
`crates/foundation/schema/src/definition_validation/field_mutation.rs` and the
version gate in `crates/database/db/src/definition/patch/store.rs`. -/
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
  -- Whether the new field name is empty.
  emptyName : Bool
  -- Whether the new kind is the missing `None` kind.
  kindNone : Bool
  -- Whether the new CRDT type is missing `None`.
  crdtNone : Bool
  deriving DecidableEq, Repr

-- Only these properties have a supported migration path.
def supportedProperty : Property -> Bool
  | .name => true
  | .kind => true
  | .crdtType => true
  | _ => false

-- A change is supported exactly when it changes at least one property, is not
-- relational, keeps a nonempty name, keeps a kind and CRDT type, and touches
-- only the three supported properties.
def supported (change : Change) : Bool :=
  change.properties ≠ [] &&
    !change.relation &&
    !change.emptyName &&
    !change.kindNone &&
    !change.crdtNone &&
    change.properties.all supportedProperty

-- A supported change requires a lens migration on the version edge.
def requiresLens (change : Change) : Bool :=
  supported change

-- Every other nonempty change keeps the existing refusal.
def refused (change : Change) : Bool :=
  !requiresLens change && change.properties ≠ []

-- A name, kind and CRDT change is the supported migration path.
theorem name_kind_crdt_requires_lens :
    requiresLens ⟨[.name, .kind, .crdtType], false, false, false, false⟩ = true := by
  decide

-- A default-value change is refused even if it is the only change.
theorem default_value_refused :
    refused ⟨[.defaultValue], false, false, false, false⟩ = true := by
  decide

-- A change to a relation field is refused.
theorem relation_refused :
    refused ⟨[.name], true, false, false, false⟩ = true := by
  decide

-- An empty replacement name is refused.
theorem empty_name_refused :
    refused ⟨[.name], false, true, false, false⟩ = true := by
  decide

-- Removing the existing kind cannot use the migration path.
theorem missing_kind_refused :
    refused ⟨[.kind], false, false, true, false⟩ = true := by
  decide

-- A change with no changed properties is neither migrated nor refused.
theorem unchanged_not_required_or_refused :
    requiresLens ⟨[], false, false, false, false⟩ = false ∧
      refused ⟨[], false, false, false, false⟩ = false := by
  decide

end SchemaFieldMutation
