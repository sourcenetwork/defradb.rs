-- A frozen catalog can store a definition inline or point to a version record.
-- A reader must decode what the frozen catalog says, even if the live name exists.
-- crates/database/db/src/collection/loader.rs load_collection_from_systemstore_impl
-- handles both encodings; provider.rs TxnCollectionProvider::get_collection uses it.
namespace AutocommitQuerySnapshot

-- A stored name is either the definition itself or a pointer to its version.
inductive NameEntry (Version Definition : Type) where
  -- The name directly contains the definition.
  | inline (definition : Definition)
  -- The name contains the key for a separate record.
  | reference (version : Version)

-- Read the frozen name and, for a reference, follow it in the same catalog.
-- The switches distinguish an inline-aware reader and one fenced to the snapshot.
def resolve {Version Definition : Type} (name : Option (NameEntry Version Definition))
    (frozenVersions : Version → Option Definition) (live : Option Definition)
    (decodeInline allowLiveFallback : Bool) : Option Definition :=
  match name with
  -- An inline definition needs no second lookup. A reader that only follows
  -- pointers finds no version record named by the inline bytes.
  | some (.inline definition) => if decodeInline then some definition else none
  -- A reference must be followed in the frozen version map.
  | some (.reference version) => (frozenVersions version).or (if allowLiveFallback then live else none)
  -- Only a writable transaction may fall back to the live name.
  | none => if allowLiveFallback then live else none

-- A name added after the read opened cannot satisfy a missing frozen lookup.
theorem readOnly_missing_name {Version Definition : Type}
    (versions : Version → Option Definition) (later : Definition) :
    resolve none versions (some later) true false = none := by
  -- The absent name takes the read-only branch, not the live fallback.
  rfl

-- An inline definition wins even if the newer catalog has a different value.
theorem readOnly_inline_definition {Version Definition : Type}
    (versions : Version → Option Definition) (frozen later : Definition) :
    resolve (some (.inline frozen)) versions (some later) true false = some frozen := by
  -- The inline branch returns the frozen definition without following a pointer.
  rfl

-- Re-enabling live fallback admits the name added after the read opened.
theorem live_fallback_leaks_later_name {Version Definition : Type}
    (versions : Version → Option Definition) (later : Definition) :
    resolve none versions (some later) true true = some later := by
  -- The absent name now takes the live fallback.
  rfl

-- Disabling inline decoding loses a definition that was present when the read opened.
theorem skipping_inline_loses_definition {Version Definition : Type}
    (versions : Version → Option Definition) (frozen : Definition) :
    resolve (some (.inline frozen)) versions none false false = none := by
  -- There is nothing to read when the reader skips the inline bytes.
  rfl

-- Close the namespace for frozen catalog lookup.
end AutocommitQuerySnapshot
