-- A reader asks for one document. The server puts its ID first, then walks
-- the schema, skipping the ID and links. This must give exactly the same
-- answer as asking for each scalar and scalar array explicitly.
-- Rust: crates/engine/query/src/rest/operations.rs, RestOperationsImpl::fetch_full_document.
-- Requirement: defra.http.document_leaves. GraphQL lookup and JSON rendering are assumed.

namespace RestDocumentLeaves -- Keep these field names local.

inductive Field where -- A schema field paired with its value in the requested row.
  | id -- The ID is supplied separately even if the schema also lists it.
  | scalar (name value : Nat) -- Numbers stand for arbitrary names and scalar values.
  | array (name : Nat) (slots : List (Option Nat)) -- Any length, with null slots allowed.
  | relation (name : Nat) (many : Bool) -- A link or list of links needs a subquery.

def includeField : Field → Bool -- Decide which extra fields the adapter requests.
  | .id => false -- Do not request the ID twice.
  | .relation .. => false -- Neither kind of link is a leaf.
  | _ => true -- Keep every remaining field.

def explicit : List Field → List Field -- A caller explicitly asks for the leaf values.
  | [] => [] -- No fields remain.
  | .scalar n v :: rest => .scalar n v :: explicit rest -- Keep this scalar.
  | .array n xs :: rest => .array n xs :: explicit rest -- Keep every slot, in place.
  | _ :: rest => explicit rest -- No other kind belongs in the caller's list.

-- Filtering a schema of any length keeps exactly the caller's explicit leaves.
theorem leaves (fields : List Field) : fields.filter includeField = explicit fields := by
  induction fields with -- Walk down the schema one field at a time.
  | nil => rfl -- Both lists start empty.
  | cons field rest ih => -- The remaining fields already agree.
    cases field <;> simp [includeField, explicit, ih] -- Check each possible first field.

-- With the ID prepended, the complete selections agree even for an empty schema.
theorem sameSelection (fields : List Field) : -- Compare the two complete requests.
    Field.id :: fields.filter includeField = Field.id :: explicit fields := by
  rw [leaves] -- The suffixes agree, and both start with the same ID.

end RestDocumentLeaves -- End of the document read proof.
