/-!
The collection definition carries one optional wire field named `local`. A
replicable collection omits it, preserving the bytes and CID it had before the
field existed. A local-only collection writes `true`, and decoding the absent
field gives the default `false`.

Rust anchors: `crates/foundation/defra-core/src/block_delta.rs`
`CollectionDefinitionDeltaPayload::with_local`,
`crates/foundation/defra-core/src/ipld/to_ipld.rs`
`TryFrom<&CollectionDefinitionDeltaPayload> for Ipld`, and
`crates/foundation/defra-core/src/ipld/from_ipld.rs`
`TryFrom<&Ipld> for CollectionDefinitionDeltaPayload`.
-/

namespace LocalOnlyCollections

-- The wire form of the optional `local` field.
inductive LocalWire where
  -- The field is absent, which is the ordinary replicable collection.
  | absent
  -- The field is present with the only value the encoder writes.
  | presentTrue
deriving DecidableEq, Repr

-- Encode the collection's local-only bit as the optional wire field.
def encodeLocal (only : Bool) : LocalWire :=
  if only then LocalWire.presentTrue else LocalWire.absent

-- Decode the optional wire field, defaulting an absent field to false.
def decodeLocal : LocalWire → Bool
  -- An absent field means the collection is replicable.
  | LocalWire.absent => false
  -- A present true flag means the collection is local-only.
  | LocalWire.presentTrue => true

-- Decoding an encoded bit gives back the same bit.
theorem local_roundtrip (only : Bool) : decodeLocal (encodeLocal only) = only := by
  -- There are only two Boolean cases, and each simplifies directly.
  cases only <;> simp [encodeLocal, decodeLocal]

-- A replicable collection has no `local` field on the wire.
theorem replicable_omits_field : encodeLocal false = LocalWire.absent := by
  -- This is the definition of the false branch.
  simp [encodeLocal]

-- A local-only collection writes the true flag.
theorem local_writes_true : encodeLocal true = LocalWire.presentTrue := by
  -- This is the definition of the true branch.
  simp [encodeLocal]

-- The two collection kinds do not share a wire form.
theorem local_changes_wire : encodeLocal false ≠ encodeLocal true := by
  -- The absent form and the present-true form are distinct constructors.
  simp [encodeLocal]

end LocalOnlyCollections
