/-!
# BackupAwaitedState: an awaited record reads back as written

The story, in plain words. An import that stopped before its relationships
leaves what it created awaiting its owner: nobody reads it. An export of that
node writes each such lock into the backup as a state record of kind
`awaited`, so the node that imports the export keeps the object closed too.
The record names the object (its policy, resource and ID), the backup whose
unfinished import holds it (`holder`, that backup's header CID) and, for a
document, its genesis; a `@branchable` collection's own record has no genesis,
and the writer writes no `genesis` key for it.

A reader has to get it back exactly: a holder read as another file would let
the wrong file's import open the object, a document read as a collection would
skip the genesis check, and a `null` genesis read as absent would turn a
damaged document record into a collection's. And a reader that does not know
the record must never meet it: a file holding one is written at format major
2, which a reader of major 1 refuses before it applies anything, and an
`awaited` record in a file of another major is refused.

Who acts: the exporter writes the record (`db`'s `backup/car_export/run.rs`
`write_awaited`); the importer reads it (`backup/car_import/restore.rs`) and
writes the lock again (`backup/car_import/awaited.rs` `carry`).

What is promised:
- every record the writer writes reads back as itself, a document's and a
  collection's alike (`decode_encode`);
- a collection's record writes no `genesis` key (`encode_no_genesis_key`), and
  a record with none reads as a collection's
  (`decode_absent_genesis_is_a_collection`);
- a document's record writes its genesis (`encode_genesis_key`);
- a `null` genesis is refused, not read as absent
  (`decode_refuses_a_null_genesis`), and so is a holder that is not a CID
  (`decode_refuses_a_text_holder`);
- an `awaited` record is read only in a major 2 file
  (`admitted_awaited_only_in_major_two`), and every other kind is read as before
  (`admitted_other_kinds`).

Assumed, not modelled: the bytes. Turning the map into DAG-CBOR and back is
`BackupRecordKind`'s and `BackupRecordWalk`'s; this model starts from values of
that shape. A CID is the number standing for its bytes.

What this proves for: `defra.backup.car.format.state`'s `"awaited"` record.

Rust anchors: `AwaitedState` in `crates/building-blocks/car/src/record/state.rs`
(its `skip_serializing_if` on `genesis` is encode_no_genesis_key here, and
`cid_bytes::optional`, which refuses a `null`, is
decode_refuses_a_null_genesis); `FORMAT_MAJOR_AWAITED` in
`crates/building-blocks/car/src/record/header.rs`; `push_state` in
`crates/building-blocks/car/src/reader.rs` and `record` in
`crates/building-blocks/car/src/writer.rs`, each refusing the record outside
major 2 (admitted here).
-/

namespace BackupAwaitedState

/-! ## 1. The wire, the record, and looking a key up -/

/-- One item of a record's wire: the shapes an awaited record's values take,
and `null`, which a reader has to tell from an absent key. -/
inductive Item where
  /-- A CID, as the number standing for its bytes. -/
  | cid (bytes : Nat)
  /-- Text, such as a policy ID or a document ID. -/
  | text (s : String)
  /-- The `null` item: a value where none was meant. -/
  | null
deriving Repr, DecidableEq

/-- A record's wire: its fields. -/
abbrev Record := List (String × Item)

/-- Read a key's value: the first field with that key, or none. -/
def lookup (key : String) : Record → Option Item
  | [] => none
  | (k, v) :: rest => if k = key then some v else lookup key rest

/-! ## 2. The record, written and read -/

/-- An awaited record's values. -/
structure Awaited where
  /-- The policy the object is registered under. -/
  policy : String
  /-- The policy's resource. -/
  resource : String
  /-- The document ID, or the collection ID. -/
  object : String
  /-- A document's genesis; none for a collection. -/
  genesis : Option Nat
  /-- The header CID of the backup whose unfinished import holds the lock. -/
  holder : Nat
deriving Repr, DecidableEq

/-- The `genesis` field, written only for a document. -/
def genesisField : Option Nat → Record
  | some genesis => [("genesis", .cid genesis)]
  | none => []

/-- The writer: the record's fields, `genesis` only when there is one. -/
def encode (a : Awaited) : Record :=
  [("$dbk", .text "state"), ("kind", .text "awaited"), ("policy", .text a.policy),
    ("resource", .text a.resource), ("object", .text a.object)]
    ++ genesisField a.genesis ++ [("holder", .cid a.holder)]

/-- A text value, or nothing for any other. -/
def textOf : Option Item → Option String
  | some (.text s) => some s
  | _ => none

/-- A CID value, or nothing for any other. -/
def cidOf : Option Item → Option Nat
  | some (.cid c) => some c
  | _ => none

/-- The genesis: an absent key reads as none (a collection), a CID as that
genesis, and anything else, `null` included, is refused (the outer none). -/
def genesisOf : Option Item → Option (Option Nat)
  | none => some none
  | some (.cid c) => some (some c)
  | some _ => none

/-- The reader. -/
def decode (r : Record) : Option Awaited := do
  let dbk ← textOf (lookup "$dbk" r)
  let kind ← textOf (lookup "kind" r)
  if dbk ≠ "state" ∨ kind ≠ "awaited" then none
  let policy ← textOf (lookup "policy" r)
  let resource ← textOf (lookup "resource" r)
  let object ← textOf (lookup "object" r)
  let genesis ← genesisOf (lookup "genesis" r)
  let holder ← cidOf (lookup "holder" r)
  pure { policy, resource, object, genesis, holder }

/-! ## 3. What the reader gets back -/

/-- Promise: every record the writer writes reads back as itself. -/
theorem decode_encode (a : Awaited) : decode (encode a) = some a := by
  -- A document's record and a collection's differ only in `genesis`.
  cases a with
  | mk policy resource object genesis holder =>
    cases genesis <;>
      simp [decode, encode, genesisField, lookup, textOf, cidOf, genesisOf]

/-- Promise: a collection's record writes no `genesis` key. -/
theorem encode_no_genesis_key (a : Awaited) (h : a.genesis = none) :
    lookup "genesis" (encode a) = none := by
  -- No field the writer writes is `genesis`.
  simp [encode, h, genesisField, lookup]

/-- Promise: a document's record writes its genesis. -/
theorem encode_genesis_key (a : Awaited) (g : Nat) (h : a.genesis = some g) :
    lookup "genesis" (encode a) = some (.cid g) := by
  simp [encode, h, genesisField, lookup]

/-- Promise: a record with no `genesis` key reads as a collection's. -/
theorem decode_absent_genesis_is_a_collection (a : Awaited) (h : a.genesis = none) :
    (decode (encode a)).map Awaited.genesis = some none := by
  -- The round trip gives back the record, whose genesis is none.
  simp [decode_encode, h]

/-- The record a writer never writes: a collection's, with a `null` genesis
added after its fields. -/
def withNullGenesis (a : Awaited) : Record :=
  encode { a with genesis := none } ++ [("genesis", .null)]

/-- Promise: a `null` genesis is refused, not read as a collection's. -/
theorem decode_refuses_a_null_genesis (a : Awaited) :
    decode (withNullGenesis a) = none := by
  simp [withNullGenesis, decode, encode, genesisField, lookup, textOf, genesisOf]

/-- Promise: a holder that is not a CID is refused. -/
theorem decode_refuses_a_text_holder (a : Awaited) (s : String) :
    decode ((encode a).map fun (k, v) => if k = "holder" then (k, .text s) else (k, v))
      = none := by
  cases a with
  | mk policy resource object genesis holder =>
    cases genesis <;>
      simp [decode, encode, genesisField, lookup, textOf, cidOf, genesisOf]

/-! ## 4. Which files hold it -/

/-- The format major a file holding an awaited record is written at. -/
def majorAwaited : Nat := 2

/-- Whether a reader admits a state record of `kind` in a file of `major`:
an awaited record only at its major, every other kind as before. -/
def admitted (major : Nat) (kind : String) : Bool :=
  kind != "awaited" || major == majorAwaited

/-- Promise: an awaited record is read only in a major 2 file. -/
theorem admitted_awaited_only_in_major_two (major : Nat) :
    admitted major "awaited" = true ↔ major = 2 := by
  simp [admitted, majorAwaited]

/-- Promise: every other kind is read whatever the major. -/
theorem admitted_other_kinds (major : Nat) (kind : String) (h : kind ≠ "awaited") :
    admitted major kind = true := by
  simp [admitted, h]

end BackupAwaitedState
