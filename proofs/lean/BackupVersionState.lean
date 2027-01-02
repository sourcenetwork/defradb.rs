/-!
# BackupVersionState: a version's set, relations and metadata read back as written

The story, in plain words. A backup file holds, besides blocks, small records
that say what a node needs to rebuild itself. One of them is a collection
version's state record. Most of what a version is lives in blocks: each field
that holds a document value has its own definition block. Two things are in no
block at all. The first is the collection set: collections whose relations are
circular at creation time form a set, and the block a set is names its members'
IDs — nothing anywhere says which member a given version is. The second is a
relation's secondary side, the field that reads the relation the other way: a
node keeps it locally and writes no block for it, so a version rebuilt from
blocks alone has neither the field nor its name.

So the record carries them, and a reader has to get them back exactly. It
carries a third thing no block states: the order a version keeps its fields in.
A merge that rebuilds a version from blocks alone meets the fields in the
blocks' order, and a patch appends the fields it adds to a version already
ordered, so neither the blocks nor the names say where a field belongs; the
record states the order, beside the relations.

The record carries four more pieces of metadata no definition block states: a
view's materialized flag, a GraphQL interface's embedded-only flag, each
field's default value and array-size constraint, and the automatic embedding
configurations. The writer omits each key when it has the default, so a file
written before these keys existed reads as a live, ordinary collection with no
defaults, sizes or embeddings. A field default is carried as JSON text because
DAG-CBOR has no floats, so it must parse as JSON when applied.

The record is a map from key to value. The writer writes `collectionSet` only
when the version is a set member, and `relations` with `fieldOrder` only when
the version has a relation; every other version's record is the bytes it was
before these keys existed, which is what lets a file written by an older node
read as it did. A
reader treats a key that is not there as "none of these", and an explicit `null`
as damage: a `null` names no set and no field, so a reader that took it for
"absent" would silently restore a version nobody wrote.

Who acts: the exporter writes the record (`db`'s `backup/car_export/state.rs`);
the importer reads it (`db`'s `backup/car_import/state.rs`) and applies what it
reads to the version the blocks rebuilt.

What can happen: a version with or without a set; with no relation, one
relation, or many; a relation field whose shape a definition block carries (the
primary side) and one whose shape it does not (the secondary side, and the ID
field beside it); a custom CRDT name beside a CRDT code; a key that is absent, a
`null`, or a value that is not the key's shape.

What must never happen: a written value read back as another; an absent key read
as damage (a file from an older node would be refused); a `null` read as absent
(a damaged file would be restored as a version nobody wrote).

What is promised:
- a version with no set, and one with no relation, write no key for it
  (`encode_set_only_for_a_member`, `encode_relations_only_when_present`), and a
  record without them reads as a version with none (`decodeSet_absent`,
  `decodeVersion_encode_set` does the member case);
- every value the writer writes reads back as itself: a target
  (`decodeTarget_encode`), an uncarried field with or without a FieldID or a
  custom CRDT name (`decodeUncarried_encode`), a relation with or without a
  shape (`decodeRelation_encode`), a list of them (`decodeRelations_encode`) and
  a set body (`decodeSetBody_encode`);
- so the whole record round-trips (`decodeVersion_encode`): the set a member
  wrote is the set read back, the relations it wrote are the relations read
  back, in order, and so is the order itself (`decodeOrderOf_encode_with`);
- a version that stated no order reads as no order
  (`decodeOrderOf_encode_with_no_order`), and one whose fields came out ordered
  writes no key at all (`encode_no_order_for_an_empty_list`);
- a `null` is refused rather than read as absent: for the set (`decodeSet_null`),
  for a relation's shape (`decodeRelation_null_shape`), for the relations list
  (`decodeRelations_null`), for a custom CRDT name
  (`decodeUncarried_refuses_a_null_name`), for a field's ID
  (`decodeUncarried_refuses_a_null_id`) and for the order (`decodeOrder_null`),
  and a set body missing a field is refused
  (`decodeSetBody_refuses_a_short_body`);
- a custom CRDT name that is not text is refused, not read as none
  (`customOf_refuses_a_non_text_name`), and so is a FieldID that is not text
  (`idOf_refuses_a_non_text_id`): with no name the field's code would be read as
  a native CRDT's, and with no ID the field as one nothing numbered;
- the order is written only beside the relations
  (`encode_order_only_with_relations`) and reads back as the names written
  (`lookup_field_order_after_relations`);
- the version metadata keys are written only for a non-default value, an older
  record without them reads as false flags and empty lists
  (`readMetadata_absent`, `decodeVersionMetadata_encode`), and a written field
  metadata map or embedding configuration reads back as itself in order
  (`decodeFieldMetadata_encode`, `decodeEmbedding_encode`,
  `decodeMetadataList_encode`, `decodeEmbeddingList_encode`), while an explicit
  `null` default value or token limit is refused (`null_metadata_is_refused`);
- restoring the record onto a version the blocks rebuilt adds every relation
  field no block carried, with the record's whole shape
  (`relateField_adds_the_missing_field`,
  `restoreMetadata_has_the_uncarried_field`), restores the array flag a
  definition block omits on a relation field the blocks rebuilt
  (`relateField_restores_the_array_flag`), refuses a missing field the
  record gives no shape for (`relateField`), and places the fields in the
  record's order (`restoreMetadata_sorted`), and the whole round trip holds
  (`decodeVersion_encode_restores`); without `relate_field` the added field is
  missing (`restoreWithoutAdding_lacks_the_uncarried_field`) and without
  `order_fields` the blocks' order stays (`restoreWithoutOrder_keeps_the_blocks_order`).

Assumed, not modelled: the bytes. Turning the map into DAG-CBOR and back is
`BackupRecordKind`'s and `BackupRecordWalk`'s; this model starts from values of
that shape and ends at them. Numbers are `Int` here: a relative ID is a signed
32-bit number on the wire and a CRDT code an unsigned byte, and this model only
needs each to read back as itself. What a record's other keys hold — the
collection and version IDs, the indexes, the policy, the `@branchable` flag — is
the format's and is not changed here, so it is not restated.

What this proves for: `defra.backup.car.format.state`'s "version" record, the
`collectionSet` and `relations` keys, and what `defra.backup.car.import.relations`
restores from them.

Rust anchors: `VersionState::with_collection_set` and
`VersionState::with_relations` in
`crates/building-blocks/car/src/record/state.rs` build the record; the same
file's `CollectionSetRef`, `RelationField`, `UncarriedField`, `FieldTarget`,
`FieldMetadata` and `VectorEmbeddingState` are the shapes this model restates,
and its `absent_or` deserializer is the refusal of an explicit `null` that
`decodeSet_null`, `decodeRelation_null_shape` and `null_metadata_is_refused`
prove; the `skip_serializing_if` attributes on those fields are
`encode_set_only_for_a_member` and `encode_relations_only_when_present`. The
exporter that fills them is `versions` and `relations` in
`crates/database/db/src/backup/car_export/state.rs`; the importer that applies
them is `relate`, `relate_field` and `apply_metadata` in
`crates/database/db/src/backup/car_import/state.rs`.
-/

namespace BackupVersionState

/-! ## 1. The wire, the record, and looking a key up -/

/-- One item of a record's wire: the shapes a version state record's values
take. `null` is here on its own because it is the one value a reader has to tell
from an absent key. -/
inductive Item where
  /-- A CID, as the number of bytes it takes. -/
  | cid (bytes : Nat)
  /-- A number, such as a relative ID or a CRDT code. -/
  | int (n : Int)
  /-- A boolean, such as whether a relation side is primary. -/
  | bool (b : Bool)
  /-- Text, such as a field or relation name. -/
  | text (s : String)
  /-- A list of items. -/
  | list (items : List Item)
  /-- A map, as its fields. -/
  | map (fields : List (String × Item))
  /-- The `null` item: a value where none was meant. -/
  | null
deriving Repr

/-- A record's wire: its fields, in no particular order. -/
abbrev Record := List (String × Item)

/-- Read a key's value: the first field with that key, or none. A well-formed
record names each key once, so "the first" is "the one". -/
def lookup (key : String) : Record → Option Item
  -- No fields left: the key is absent.
  | [] => none
  -- This field names the key: its value is the one.
  | (k, v) :: rest => if k = key then some v else lookup key rest

/-- The two keys a version's record adds are different, so a reader of one steps
over the other's field. -/
theorem set_key_ne_rel : ("collectionSet" : String) ≠ "relations" := by decide

/-- Promise: a record's one field is read back under its own key. -/
theorem lookup_single_same (key : String) (v : Item) : lookup key [(key, v)] = some v := by
  -- The one field names the key, so the reader takes it.
  simp [lookup]

/-- Promise: a record's one field is not read back under another key. -/
theorem lookup_single_other {key other : String} (v : Item) (ne : other ≠ key) :
    lookup other [(key, v)] = none := by
  -- The one field names another key, so the reader steps over it into nothing.
  simp [lookup, Ne.symm ne]


/-! ## 2. What a relation field and a set are -/

/-- What a field a definition block does not carry holds: its kind, as the
record states it. -/
inductive Target where
  /-- A scalar, by the numeric kind a field block writes. -/
  | kind (code : Int)
  /-- A relation to another collection, by that collection's ID. -/
  | collection (id : Nat) (array : Bool)
  /-- A relation to a member of this collection's set, by its relative ID. -/
  | relative (relativeId : Int) (array : Bool)
  /-- A relation to this collection itself. -/
  | this (array : Bool)
deriving Repr, DecidableEq

/-- A relation field's uncarried shape: what the field holds, its CRDT code,
and the custom CRDT's name when the code names one. -/
structure Uncarried where
  /-- The field's kind. -/
  target : Target
  /-- The FieldID a patch numbered the field with, or the empty name when
  nothing did: the field the node's merge could not place carries it here. -/
  id : String
  /-- The CRDT's code. -/
  crdt : Int
  /-- The custom CRDT's name beside the code, when there is one. -/
  custom : Option String
deriving Repr, DecidableEq

/-- One relation field of a version, as no definition block states it. -/
structure Relation where
  /-- The field's name. -/
  name : String
  /-- The relation both sides share. -/
  relationName : String
  /-- Whether this side stores the related document's ID. -/
  primary : Bool
  /-- The field's shape, when no block carries it. -/
  uncarried : Option Uncarried
deriving Repr, DecidableEq

/-- A version's set membership: the set's ID and this version's place in it. -/
structure SetBody where
  /-- The set's ID. -/
  id : Nat
  /-- This version's place in the set. -/
  relativeId : Int
deriving Repr

/-! ## 3. Writing them -/

/-- Writing a target: a map whose one key says which variant it is. -/
def encodeTarget : Target → Item
  -- A scalar: its numeric kind.
  | .kind code => .map [("kind", .int code)]
  -- A relation to another collection: its ID and whether it holds many.
  | .collection id array =>
    .map [("collection", .map [("id", .cid id), ("array", .bool array)])]
  -- A relation to a set member: its relative ID and whether it holds many.
  | .relative relativeId array =>
    .map [("relative", .map [("relativeId", .int relativeId), ("array", .bool array)])]
  -- A relation to this collection: only whether it holds many.
  | .this array => .map [("this", .map [("array", .bool array)])]

/-- Writing an uncarried field: its target and CRDT code, the FieldID a patch
numbered it with, and the custom name, each only when there is one. -/
def encodeUncarried (u : Uncarried) : Item :=
  .map <|
    [("target", encodeTarget u.target), ("crdt", .int u.crdt)] ++
      -- No ID: nothing numbered the field, so no key, and a reader takes its
      -- absence for the empty ID it is.
      (if u.id = "" then [] else [("id", .text u.id)]) ++
      match u.custom with
      -- No custom name: no key, so a native CRDT's field is the bytes it was
      -- before custom types existed.
      | none => []
      -- A custom name: the key, so the reader can name the type again.
      | some name => [("customCrdt", .text name)]

/-- Writing a relation field: its three names, and its shape only when no block
carries it. -/
def encodeRelation (r : Relation) : Item :=
  .map <|
    [ ("name", .text r.name)
    , ("relationName", .text r.relationName)
    , ("primary", .bool r.primary) ] ++
      match r.uncarried with
      -- A field a block carries: no shape here, and no key.
      | none => []
      -- A field no block carries: the whole shape.
      | some u => [("uncarried", encodeUncarried u)]

/-- The set's key's value: the set's ID and this version's place in it. -/
def encodeSet (body : SetBody) : Item :=
  .map [("id", .cid body.id), ("relativeId", .int body.relativeId)]

/-- A version's record, for the keys this model covers: the set only when the
version is a member, and the relations, with the order it keeps its fields in,
only when it has one. -/
def encode (set : Option SetBody) (relations : List Relation) (order : List String) :
    Record :=
  (match set with
    -- No set: no key, so an older reader reads the record it always did.
    | none => []
    -- A member: the set's ID and this version's place in it.
    | some body => [("collectionSet", encodeSet body)]) ++
    match relations with
    -- No relation: no key.
    | [] => []
    -- One key, holding every relation field, and the order beside it when the
    -- order says anything: Rust and Go write `fieldOrder` only for a
    -- non-empty list, so a version whose blocks came out ordered writes none.
    | rs => [("relations", .list (rs.map encodeRelation))] ++
        (if order = [] then [] else [("fieldOrder", .list (order.map .text))])

/-! ## 4. Settling a key to absent, damage or a value -/

/-- A field's value as a reader settles it: absent, damage, or the value. Absent
and damage are different answers on purpose — one is an older file the reader
must accept, the other a broken file it must refuse. -/
inductive Read (α : Type) where
  /-- The key is not there: an older file, which reads as none of these. -/
  | absent
  /-- The key holds no value this reader accepts. -/
  | refused
  /-- The key holds this value. -/
  | value (v : α)

/-- Settle a key's lookup: no key is absent, a `null` is damage, and any other
value goes to the key's own reader. -/
def settle (found : Option Item) (decode : Item → Option α) : Read α :=
  match found with
  -- No key: an older file, which reads as none of these.
  | none => Read.absent
  -- An explicit `null`: a value where none was meant, so damage.
  | some .null => Read.refused
  -- A value: the key's own reader decides.
  | some item =>
    match decode item with
    | some v => Read.value v
    | none => Read.refused

/-- Promise: a value that is no `null`, read by the key's own reader, settles to
the value it reads back as. This is the step every round trip takes. -/
theorem settle_some {item : Item} {decode : Item → Option α} {value : α}
    (notNull : item ≠ .null) (decoded : decode item = some value) :
    settle (some item) decode = Read.value value := by
  -- The `null` arm does not apply, and the reader answers a value.
  simp [settle, notNull, decoded]

/-! ## 5. Reading each shape back -/

/-- Reading a target: the one variant key the writer wrote, with the fields
that variant has. -/
def decodeTarget : Item → Option Target
  | .map fields =>
    match lookup "kind" fields with
    | some (.int code) => some (.kind code)
    | _ =>
      match lookup "collection" fields with
      | some (.map inner) =>
        match lookup "id" inner, lookup "array" inner with
        | some (.cid id), some (.bool array) => some (.collection id array)
        | _, _ => none
      | _ =>
        match lookup "relative" fields with
        | some (.map inner) =>
          match lookup "relativeId" inner, lookup "array" inner with
          | some (.int relativeId), some (.bool array) => some (.relative relativeId array)
          | _, _ => none
        | _ =>
          match lookup "this" fields with
          | some (.map inner) =>
            match lookup "array" inner with
            | some (.bool array) => some (.this array)
            | _ => none
          | _ => none
  -- Anything but a map names no target.
  | _ => none

/-- The custom CRDT's name a field's map holds: the text under its key, or none
when there is no key. A value that is not text names no type, and with no name
the field's code would be read as a native CRDT's, so it is damage: Rust's
`Option<String>` refuses it rather than reading `None`, and the two must agree
(`AGENTS.md` section 8). -/
def customOf (fields : Record) : Option (Option String) :=
  match lookup "customCrdt" fields with
  | none => some none
  | some (.text name) => some (some name)
  | some _ => none

/-- The FieldID a field's map holds: the text under its key, or the empty name
when there is no key. A value that is not text names no ID, and reading it as
the empty name would describe the field as one nothing numbered, so it is
damage. -/
def idOf (fields : Record) : Option String :=
  match lookup "id" fields with
  | none => some ""
  | some (.text id) => some id
  | some _ => none

/-- Reading an uncarried field, `null` included: a `null` holds no target, so
the whole field is damage. A custom name or an ID that is neither text nor
absent is damage too, as the code's CRDT type cannot be named without the one
and the field's place in the version cannot be told without the other. -/
def decodeUncarried : Item → Option Uncarried
  | .map fields =>
    match lookup "target" fields, lookup "crdt" fields with
    | some target, some (.int crdt) =>
      match decodeTarget target, customOf fields, idOf fields with
      | some target, some custom, some id => some { target, id, crdt, custom }
      | _, _, _ => none
    | _, _ => none
  | _ => none

/-- Reading a relation field: its three names must be there, and its shape only
when the writer wrote one. A `null` shape is damage, not "carried". -/
def decodeRelation : Item → Option Relation
  | .map fields =>
    match lookup "name" fields, lookup "relationName" fields, lookup "primary" fields with
    | some (.text name), some (.text relationName), some (.bool primary) =>
      match lookup "uncarried" fields with
      -- No key: the field's shape is a block's.
      | none => some { name, relationName, primary, uncarried := none }
      -- A `null` names no shape: damage, not a carried field.
      | some .null => none
      -- A shape: it must read.
      | some item =>
        (decodeUncarried item).map fun uncarried =>
          { name, relationName, primary, uncarried := some uncarried }
    | _, _, _ => none
  | _ => none

/-- Reading the relations list. -/
def decodeRelations : Item → Option (List Relation)
  -- A `null` names no list: damage, not "no relations".
  | .null => none
  | .list items => items.mapM decodeRelation
  | _ => none

/-- Reading a set's value: both of its fields must be there. -/
def decodeSetBody : Item → Option SetBody
  | .map fields =>
    match lookup "id" fields, lookup "relativeId" fields with
    | some (.cid id), some (.int relativeId) => some { id, relativeId }
    | _, _ => none
  | _ => none

/-- Reading the set key: absent is a version with no set, a `null` is damage,
and a value must read. -/
def decodeSet (fields : Record) : Read SetBody :=
  settle (lookup "collectionSet" fields) decodeSetBody

/-- Reading the relations key: absent is a version with no relation, a `null` is
damage, and a list must read. -/
def decodeRelationList (fields : Record) : Read (List Relation) :=
  settle (lookup "relations" fields) decodeRelations

/-- Reading a list of names: every one must be text, since a name that is not
is one no version has. -/
def decodeNames : List Item → Option (List String)
  | [] => some []
  | .text name :: rest =>
    match decodeNames rest with
    | some names => some (name :: names)
    | none => none
  | _ => none

/-- Reading a field order's value: a `null` names no order, which is damage
rather than "by name", and a list must hold names. -/
def decodeOrder : Item → Option (List String)
  | .null => none
  | .list items => decodeNames items
  | _ => none

/-- Reading the order key: absent is a file that states no order, a `null` is
damage, and a list must read. -/
def decodeOrderOf (fields : Record) : Read (List String) :=
  settle (lookup "fieldOrder" fields) decodeOrder

/-- Reading the record's whole contribution to a version: its set and its
relations, each settled to absent, damage or a value. -/
def decodeSetOf (fields : Record) : Read (Option SetBody) :=
  match decodeSet fields with
  -- No key: a version with no set, which is not damage.
  | Read.absent => Read.value none
  -- A broken set: the whole record is refused.
  | Read.refused => Read.refused
  -- A set: the version is that member.
  | Read.value body => Read.value (some body)

/-- Reading the record's whole contribution to a version: the set, the
relations and the order they keep, each settled on its own. -/
def decodeVersion (fields : Record) :
    Read (Option SetBody) × Read (List Relation) × Read (List String) :=
  (decodeSetOf fields, decodeRelationList fields, decodeOrderOf fields)

/-! ## 6. The promises -/

/-- Promise: a version that is no set member writes no `collectionSet` key: an
older reader, and one that has no use for sets, reads the bytes it always read. -/
theorem encode_set_only_for_a_member (relations : List Relation) (order : List String) :
    lookup "collectionSet" (encode none relations order) = none := by
  -- The set's key is written only by the member branch; the order's key is
  -- another name, and an absent one either way.
  cases relations <;> cases order <;> simp [encode, lookup]

/-- Promise: a version with no relation writes no `relations` key, so a
scalar-only collection's record is unchanged by this format addition. -/
theorem encode_relations_only_when_present (set : Option SetBody) (order : List String) :
    lookup "relations" (encode set [] order) = none := by
  -- The list's key is written only when there is a list.
  cases set <;> simp [encode, lookup]

/-- A written target is never a `null`: the writer writes a map for it. -/
theorem encodeTarget_not_null (t : Target) : encodeTarget t ≠ .null := by
  -- Every variant writes a map.
  cases t <;> simp [encodeTarget]

/-- A written uncarried field is never a `null`. -/
theorem encodeUncarried_not_null (u : Uncarried) : encodeUncarried u ≠ .null := by
  -- It is a map whatever its custom name.
  cases u with
  | mk target crdt custom => cases custom <;> simp [encodeUncarried]

/-- A written relation is never a `null`. -/
theorem encodeRelation_not_null (r : Relation) : encodeRelation r ≠ .null := by
  -- It is a map whatever its shape.
  cases r with
  | mk name relationName primary uncarried =>
    cases uncarried <;> simp [encodeRelation]

/-- A written set is never a `null`. -/
theorem encodeSet_not_null (body : SetBody) : encodeSet body ≠ .null := by
  -- It is a map.
  simp [encodeSet]

/-- A written relations list is never a `null`: a version with no relation
writes no key at all. -/
theorem encodeRelations_not_null (relations : List Relation) :
    Item.list (relations.map encodeRelation) ≠ .null := by
  -- A list is not the `null` item.
  simp

/-- Promise: a target written and read back is the same target. -/
theorem decodeTarget_encode (t : Target) : decodeTarget (encodeTarget t) = some t := by
  -- One variant at a time: each writes the key its own reader looks for.
  cases t with
  | kind code => simp [decodeTarget, encodeTarget, lookup]
  | collection id array => simp [decodeTarget, encodeTarget, lookup]
  | relative relativeId array => simp [decodeTarget, encodeTarget, lookup]
  | this array => simp [decodeTarget, encodeTarget, lookup]

/-- Promise: an uncarried field written and read back is the same field, custom
CRDT name and all. -/
theorem decodeUncarried_encode (u : Uncarried) :
    decodeUncarried (encodeUncarried u) = some u := by
  -- The target and the code are always written; the name only when there is
  -- one, and the reader reads it as absent when there is not.
  cases u with
  | mk target id crdt custom =>
    -- The ID is written only when it is not the empty name, so both cases.
    by_cases empty : id = "" <;> cases custom <;>
      simp [encodeUncarried, decodeUncarried, decodeTarget_encode, customOf, idOf, lookup,
        empty]

/-- Promise: a relation written and read back is the same relation, whether a
block carries its shape or not. -/
theorem decodeRelation_encode (r : Relation) : decodeRelation (encodeRelation r) = some r := by
  -- The three names are always written; the shape only sometimes.
  cases r with
  | mk name relationName primary uncarried =>
    cases uncarried with
    | none => simp [encodeRelation, decodeRelation, lookup]
    | some u =>
      simp [encodeRelation, decodeRelation, lookup, encodeUncarried_not_null,
        decodeUncarried_encode]

/-- Promise: every written relation reads back as itself, in order. -/
theorem mapM_encodeRelation (relations : List Relation) :
    List.mapM decodeRelation (relations.map encodeRelation) = some relations := by
  -- One relation at a time, each read back as itself.
  induction relations with
  | nil => rfl
  | cons r rest ih =>
    simp only [List.map_cons, List.mapM_cons, decodeRelation_encode]
    simp [ih]

/-- Promise: every relation written comes back, in order. -/
theorem decodeRelations_encode (relations : List Relation) :
    decodeRelations (.list (relations.map encodeRelation)) = some relations := by
  -- The list's items, one at a time.
  simp [decodeRelations, mapM_encodeRelation]

/-- Promise: the set a member wrote is read back as that set. -/
theorem decodeSetBody_encode (body : SetBody) :
    decodeSetBody (encodeSet body) = some body := by
  -- Both of the set's fields are written, and the reader needs both.
  cases body with
  | mk id relativeId => simp [decodeSetBody, encodeSet, lookup]

/-- Promise: the set key a member wrote reads back as that set. -/
theorem decodeSet_encode (body : SetBody) :
    decodeSet [("collectionSet", encodeSet body)] = Read.value body := by
  -- The field is found, and the set's own reader reads it back.
  rw [decodeSet, lookup_single_same]
  exact settle_some (encodeSet_not_null body) (decodeSetBody_encode body)

/-- Promise: a version that is no member reads as a version with no set, not as
damage: an older file is accepted. -/
theorem decodeSet_absent (relations : List Relation) (order : List String) :
    decodeSet (encode none relations order) = Read.absent := by
  -- No key, no value to read.
  simp [decodeSet, settle, encode_set_only_for_a_member]

/-- Promise: a record whose set key is an explicit `null` is damage: a `null`
names no set, and reading it as absent would restore a version nobody wrote. -/
theorem decodeSet_null : decodeSet [("collectionSet", .null)] = Read.refused := by
  -- The `null` arm, before the set's own reader runs.
  simp [decodeSet, settle, lookup]

/-- Promise: a set value missing one of its fields is damage rather than a set
with a default, so a truncated record cannot name a set the writer did not. -/
theorem decodeSetBody_refuses_a_short_body (id : Nat) :
    decodeSetBody (.map [("id", .cid id)]) = none := by
  -- The reader needs both fields, and the second is absent.
  simp [decodeSetBody, lookup]

/-- Promise: a relation whose shape key is an explicit `null` is damage, not a
field a block carries: the writer writes the key only for a field no block
carries, so a `null` is a record nobody wrote. -/
theorem decodeRelation_null_shape :
    decodeRelation
      (.map [("name", .text "host"), ("relationName", .text "hosts"),
             ("primary", .bool false), ("uncarried", .null)]) = none := by
  -- The `null` arm fails the whole relation rather than answering "carried".
  simp [decodeRelation, lookup]

/-- Promise: a custom name that is not text is damage, not a field with none:
with no name the code would be read as a native CRDT's, and Rust's
`Option<String>` refuses the value rather than reading `None`. -/
theorem customOf_refuses_a_non_text_name (fields : Record) (item : Item)
    (found : lookup "customCrdt" fields = some item) (notText : ∀ name, item ≠ .text name) :
    customOf fields = none := by
  -- The value is there, and it is not the one shape that names a type.
  simp [customOf, found, notText]

/-- Promise: a field whose custom name is `null` is damage: the writer writes
the key only for a name, so a `null` is a record nobody wrote, as the set's and
the relations list's `null`s are. -/
theorem decodeUncarried_refuses_a_null_name :
    decodeUncarried
      (.map [("target", .map [("kind", .int 1)]), ("crdt", .int 8),
             ("customCrdt", .null)]) = none := by
  -- The target and the code read, the name does not.
  simp [decodeUncarried, decodeTarget, customOf, lookup]

/-- Promise: a field whose ID is `null` is damage: the writer writes the key
only for an ID, and reading it as the empty name would describe a field with a
block as one nothing numbered. -/
theorem decodeUncarried_refuses_a_null_id :
    decodeUncarried
      (.map [("target", .map [("kind", .int 1)]), ("crdt", .int 1),
             ("id", .null)]) = none := by
  -- The target and the code read, the ID does not.
  simp [decodeUncarried, decodeTarget, idOf, lookup]

/-- Promise: an ID that is not text is refused, not read as the empty name. -/
theorem idOf_refuses_a_non_text_id (fields : Record) (item : Item)
    (found : lookup "id" fields = some item) (notText : ∀ id, item ≠ .text id) :
    idOf fields = none := by
  -- The value is there, and it is not the one shape that names an ID.
  simp [idOf, found, notText]

/-- Promise: a `null` order is damage rather than a version with no stated
order: the writer writes the key only for a list, so a `null` is a record
nobody wrote. -/
theorem decodeOrder_null : decodeOrder .null = none := by
  -- The `null` arm.
  rfl

/-- Promise: a `null` relations list is damage rather than a version with no
relation, for the same reason as the set's. -/
theorem decodeRelations_null : decodeRelations .null = none := by
  -- The `null` arm.
  rfl

/-- Promise: a version with no relation writes no `fieldOrder` key either: the
order is the record's statement of where the fields it names belong, and a
version with no relation has no such statement. -/
theorem encode_order_only_with_relations (set : Option SetBody) (order : List String) :
    lookup "fieldOrder" (encode set [] order) = none := by
  -- The relations branch writes both keys, and it is the empty one.
  cases set <;> simp [encode, lookup]

/-- Promise: a version whose fields came out ordered writes no `fieldOrder`
key: Rust and Go write it only for a non-empty list, so a reader meets the key
only where the order says something. -/
theorem encode_no_order_for_an_empty_list (set : Option SetBody) (relations : List Relation) :
    lookup "fieldOrder" (encode set relations []) = none := by
  -- The if's empty branch is the empty list, whichever key comes first.
  cases set <;> cases relations <;> simp [encode, lookup, set_key_ne_rel]

/-- Promise: the order a version wrote comes right after its relations, and is
the names it wrote. -/
theorem lookup_field_order_after_relations (set : Option SetBody) (relation : Relation)
    (order : List String) (notEmpty : order ≠ []) :
    lookup "fieldOrder" (encode set [relation] order) = some (.list (order.map .text)) := by
  -- Either no set before the pair, or the set's field, which names another key.
  cases set <;> simp [encode, lookup, set_key_ne_rel, notEmpty]

/-- A record with no set is the list's key alone, or nothing when there is no
relation: the set's branch writes nothing. -/
theorem encode_none (relations : List Relation) (order : List String) :
    encode none relations order =
      match relations with
      | [] => []
      | rs => [("relations", .list (rs.map encodeRelation))] ++
          (if order = [] then [] else [("fieldOrder", .list (order.map .text))]) := by
  -- The set's branch is the empty one, and an append of nothing is the list.
  cases relations <;> rfl

/-- Promise: the relations key a version wrote reads back as the list it wrote. -/
theorem decodeRelationList_encode (relations : List Relation) :
    decodeRelationList [("relations", .list (relations.map encodeRelation))] =
      Read.value relations := by
  -- The field is found, and the list's own reader reads it back.
  rw [decodeRelationList, lookup_single_same]
  exact settle_some (encodeRelations_not_null relations) (decodeRelations_encode relations)

/-- Promise: the set's field is first in a member's record, so a reader of any
key finds it where it starts. -/
theorem lookup_set_any (body : SetBody) (relations : List Relation) (order : List String) :
    lookup "collectionSet" (encode (some body) relations order) = some (encodeSet body) := by
  -- The set's field comes before any relation's.
  cases relations <;> simp [encode, lookup]

/-- Promise: the set a member wrote is read back as that set, whatever else the
record holds. -/
theorem decodeSet_encode_with (body : SetBody) (relations : List Relation) (order : List String) :
    decodeSet (encode (some body) relations order) = Read.value body := by
  -- The set's field is found first, and the set's own reader reads it back.
  rw [decodeSet, lookup_set_any]
  exact settle_some (encodeSet_not_null body) (decodeSetBody_encode body)

/-- Promise: the list's field, which a member's record holds after the set's,
is read back as the list it wrote; a version with no relation has no field. -/
theorem lookup_relations_any (set : Option SetBody) (relations : List Relation) (order : List String) :
    lookup "relations" (encode set relations order) =
      match relations with
      | [] => none
      | rs => some (.list (rs.map encodeRelation)) := by
  -- Either no set before it, or the set's field, which names another key.
  cases relations with
  | nil => cases set <;> simp [encode, lookup]
  | cons r rest =>
    cases set with
    | none => simp [encode, lookup]
    | some body => simp [encode, lookup, set_key_ne_rel]

/-- Promise: the order's field, which a version with a relation holds after
the relations', is read back as the names it wrote; a version with no order
has no field. -/
theorem lookup_order_any (set : Option SetBody) (relations : List Relation) (order : List String) :
    lookup "fieldOrder" (encode set relations order) =
      match relations with
      | [] => none
      | rs =>
        match order with
        | [] => none
        | names => some (.list (names.map .text)) := by
  -- Either no set before them, or the set's field, which names another key.
  -- The version's own branches nest the same way, relations first.
  cases relations <;> cases order <;> cases set <;>
    simp [encode, lookup, set_key_ne_rel]

/-- Promise: an order a version wrote inside a relation's record reads back as
the names it wrote: the key is there for a non-empty list and for a version
that has a relation, which is the only one the exporters write it for. -/
theorem decodeOrderOf_encode_with (set : Option SetBody) (relation : Relation)
    (rest : List Relation) (names : List String) (notEmpty : names ≠ []) :
    decodeOrderOf (encode set (relation :: rest) names) = Read.value names := by
  -- The order's field is there, and the order's own reader reads every name
  -- the writer wrote.
  have reads : ∀ names, decodeNames (names.map Item.text) = some names := by
    intro names
    induction names with
    | nil => rfl
    | cons name rest ih => simp [decodeNames, ih]
  rw [decodeOrderOf, lookup_order_any]
  simp [settle, decodeOrder, decodeNames, reads names, notEmpty]

/-- Promise: a version that stated no order writes no key, so a reader meets
absence rather than an empty list: the two are the same answer here, and an
older file states neither. -/
theorem decodeOrderOf_encode_with_no_order (set : Option SetBody)
    (relations : List Relation) :
    decodeOrderOf (encode set relations []) = Read.absent := by
  cases relations <;> cases set <;> simp [decodeOrderOf, lookup, encode, settle]

/-- Promise: the relations key a version wrote reads back as the list it wrote,
whatever else the record holds; a version with no relation reads as absent. -/
theorem decodeRelationList_encode_with (set : Option SetBody) (relations : List Relation)
    (order : List String) :
    decodeRelationList (encode set relations order) =
      match relations with
      | [] => Read.absent
      | rs => Read.value rs := by
  -- The list's field, if it is there, and the list's own reader.
  rw [decodeRelationList, lookup_relations_any]
  cases relations with
  | nil => rfl
  | cons r rest =>
    exact settle_some (encodeRelations_not_null (r :: rest))
      (decodeRelations_encode (r :: rest))

/-- Promise: a version's relations read back as written, absent when it has
none. -/
theorem decodeVersion_encode_relations (set : Option SetBody) (relations : List Relation)
    (order : List String) :
    (decodeVersion (encode set relations order)).2.1 =
      match relations with
      | [] => Read.absent
      | rs => Read.value rs :=
  -- The middle of the triple is the list's read, which is the record's list.
  decodeRelationList_encode_with set relations order

/-- Promise: a version's set reads back as written, absent when it has none. -/
theorem decodeVersion_encode_set (set : Option SetBody) (relations : List Relation)
    (order : List String) :
    (decodeVersion (encode set relations order)).1 =
      match set with
      | none => Read.value none
      | some body => Read.value (some body) := by
  -- Either the member's key, or no key at all.
  cases set with
  | none => simp [decodeVersion, decodeSetOf, decodeSet_absent]
  | some body => simp [decodeVersion, decodeSetOf, decodeSet_encode_with]

/-- Promise: what a version's record writes about its set and its relations is
what reading it back gives, for every version: the round trip the exporter and
the importer rely on. -/
theorem decodeVersion_encode (set : Option SetBody) (relations : List Relation)
    (order : List String) (notEmpty : relations ≠ []) :
    (decodeVersion (encode set relations order)).1 =
        (match set with
         | none => Read.value none
         | some body => Read.value (some body)) ∧
      (decodeVersion (encode set relations order)).2.1 =
        (match relations with
         | [] => Read.absent
         | rs => Read.value rs) ∧
      (decodeVersion (encode set relations order)).2.2 =
        (match order with
         | [] => Read.absent
         | names => Read.value names) := by
  -- The relation is the one the exporter writes the order beside.
  cases relations with
  | nil => exact absurd rfl notEmpty
  | cons relation rest =>
    cases order with
    | nil =>
      -- The relations and the set read back; the order states none.
      exact ⟨decodeVersion_encode_set set (relation :: rest) [],
        decodeVersion_encode_relations set (relation :: rest) [],
        decodeOrderOf_encode_with_no_order set (relation :: rest)⟩
    | cons head tail =>
      exact ⟨decodeVersion_encode_set set (relation :: rest) (head :: tail),
        decodeVersion_encode_relations set (relation :: rest) (head :: tail),
        decodeOrderOf_encode_with set relation rest (head :: tail)
          (List.cons_ne_nil head tail)⟩

/-! ## 7. Restoring a version's relations and order -/

/-- One field of a version, as the merge handler rebuilt it from definition
blocks: its name, the relation it belongs to, whether it is the primary side,
and the shape a block gave it. `kind` and `crdt` are `none` exactly when the
merged field holds the placeholders `Scalar(None)` and `CType::None`; `id` is
the FieldID it holds, empty when nothing numbered it. -/
structure Field where
  /-- The field's name. -/
  name : String
  /-- The relation both sides share, when the field is in one. -/
  relationName : Option String
  /-- Whether this side stores the related document's ID. -/
  primary : Bool
  /-- The field's kind, when a block or an earlier field stated it. -/
  kind : Option Target
  /-- The CRDT's code, when stated. -/
  crdt : Option Int
  /-- The FieldID the version holds the field under; empty when unnumbered. -/
  id : String
deriving Repr, DecidableEq

/-- Where `place` sorts a field: whether it belongs after the named fields,
its index in that grouping, and its name for breaking ties. -/
structure Key where
  /-- Whether the field belongs after the ordered ones. -/
  after : Bool
  /-- The field's index among its grouping. -/
  index : Nat
  /-- The field's name, for breaking ties. -/
  name : String
deriving Repr, DecidableEq

/-- The field the record states for a relation no block carries: its name,
relation name, primary flag, whole shape and numbered FieldID. -/
def uncarriedField (r : Relation) (u : Uncarried) : Field :=
  Field.mk r.name (some r.relationName) r.primary (some u.target) (some u.crdt) u.id

/-- A relation target's array flag reconciled onto a block-built target of the
same kind and destination: a definition block states a relation's target
collection but not whether the side holds many, so the record restores that
bit (`reconcile_relation_array` in the Rust importer). Targets that differ are
left as the merged field holds them. -/
def reconcileTarget (existing recorded : Target) : Target :=
  match existing, recorded with
  | .collection id _, .collection recordedId array =>
    if id = recordedId then .collection id array else existing
  | .relative relativeId _, .relative recordedId array =>
    if relativeId = recordedId then .relative relativeId array else existing
  | .this _, .this array => .this array
  | _, _ => existing

/-- The relation's members filled into a field the version already holds: the
relation name and primary flag always, the kind only where the merged field
holds none or reconciled with the record's array flag, and the CRDT and ID
only where the merged field holds none. -/
def mergeField (f : Field) (r : Relation) : Field :=
  match r.uncarried with
  | none => { f with relationName := some r.relationName, primary := r.primary }
  | some u =>
    { f with
        relationName := some r.relationName
      , primary := r.primary
      , kind := match f.kind with
          | none => some u.target
          | some existing => some (reconcileTarget existing u.target)
      , crdt := f.crdt.orElse (fun _ => some u.crdt)
      , id := if f.id = "" ∧ u.id ≠ "" then u.id else f.id }

/-- `relate_field` on a version's fields, for one relation. A field the version
already holds takes the record's relation name and primary flag; the record's
kind, CRDT and ID fill in only the members the merged field lacks; a field the
version has not got is appended with the whole shape the record carries; a
missing field the record carries no shape for is refused (the None answer,
Rust's `Corrupt` refusal in `a_relation_field_no_block_carries_is_refused_by_name`). -/
def relateField (fields : List Field) (r : Relation) : Option (List Field) :=
  if fields.any (fun f => f.name == r.name) then
    some (fields.map fun f => if f.name == r.name then mergeField f r else f)
  else
    match r.uncarried with
    | none => none
    | some u => some (fields ++ [uncarriedField r u])

/-- `relate`'s `relate_field` over every relation the record lists, in order:
each relation updates the fields the one before left. -/
def relateFields (fields : List Field) : List Relation → Option (List Field)
  | [] => some fields
  | r :: rs =>
    match relateField fields r with
    | none => none
    | some fields' => relateFields fields' rs

/-- Where `place` puts a field: when the stated order names it, `after` is
false and its index is its position; otherwise `after` is true unless the order
is empty and the field is `_docID`, at index `order.length` with its name
breaking ties. -/
def place (order : List String) (f : Field) : Key :=
  match order.findIdx? (fun name => name == f.name) with
  | some p => { after := false, index := p, name := "" }
  | none => { after := !order.isEmpty || f.name != "_docID", index := order.length, name := f.name }

/-- `place` compared: a known position before an unknown one, then lower index,
then name order. -/
def KeyLe (a b : Key) : Prop :=
  (a.after = false ∧ b.after = true) ∨
  (a.after = b.after ∧
    (a.index < b.index ∨ (a.index = b.index ∧ a.name ≤ b.name)))

instance (a b : Key) : Decidable (KeyLe a b) := by
  unfold KeyLe
  infer_instance

/-- `place`'s order as the `Bool` that `List.mergeSort` takes. -/
def leKey (a b : Key) : Bool := decide (KeyLe a b)

/-- Promise: the `Bool` order is the proposition. -/
theorem bool_to_keyLe {a b : Key} (h : leKey a b = true) : KeyLe a b :=
  of_decide_eq_true h

/-- Promise: the proposition is the `Bool` order. -/
theorem keyLe_to_bool {a b : Key} (h : KeyLe a b) : leKey a b = true :=
  decide_eq_true h

/-- Promise: `place`'s order is transitive. -/
theorem keyLe_trans {a b c : Key} (h1 : KeyLe a b) (h2 : KeyLe b c) : KeyLe a c := by
  -- A pair is ordered by its after flag, index and name, one at a time.
  unfold KeyLe at *
  rcases h1 with ⟨ha, hb⟩ | ⟨hab, hob⟩
  · rcases h2 with ⟨hb', hc⟩ | ⟨hbc, hoc⟩
    · exact absurd (hb.symm.trans hb') (by decide)
    · exact Or.inl ⟨ha, hbc.symm.trans hb⟩
  · rcases h2 with ⟨hb, hc⟩ | ⟨hbc, hoc⟩
    · exact Or.inl ⟨hab.trans hb, hc⟩
    · refine Or.inr ⟨hab.trans hbc, ?_⟩
      rcases hob with hi | ⟨hieq, hname⟩
      · rcases hoc with hj | ⟨hjeq, hname2⟩
        · exact Or.inl (Nat.lt_trans hi hj)
        · exact Or.inl (hjeq ▸ hi)
      · rcases hoc with hj | ⟨hjeq, hname2⟩
        · exact Or.inl (hieq ▸ hj)
        · exact Or.inr ⟨hieq.trans hjeq, String.le_trans hname hname2⟩

/-- Promise: `place`'s order compares any two fields one way or the other. -/
theorem keyLe_total (a b : Key) : KeyLe a b ∨ KeyLe b a := by
  -- The flags are first, then the index, then the name.
  unfold KeyLe
  by_cases ha : a.after = b.after
  · rcases Nat.lt_trichotomy a.index b.index with h | h | h
    · exact Or.inl (Or.inr ⟨ha, Or.inl h⟩)
    · rcases String.le_total a.name b.name with hn | hn
      · exact Or.inl (Or.inr ⟨ha, Or.inr ⟨h, hn⟩⟩)
      · exact Or.inr (Or.inr ⟨ha.symm, Or.inr ⟨h.symm, hn⟩⟩)
    · exact Or.inr (Or.inr ⟨ha.symm, Or.inl h⟩)
  · cases aa : a.after <;> cases bb : b.after <;> simp_all

/-- Promise: `leKey` is transitive, so the sort has a well-formed order. -/
theorem leKey_trans (a b c : Key) (h1 : leKey a b = true) (h2 : leKey b c = true) :
    leKey a c = true :=
  keyLe_to_bool (keyLe_trans (bool_to_keyLe h1) (bool_to_keyLe h2))

/-- Promise: `leKey` is total. -/
theorem leKey_total (a b : Key) : (leKey a b || leKey b a) = true := by
  -- One of the two directions holds, so their or is true.
  rcases keyLe_total a b with h | h <;> simp [leKey, h]

/-- `order_fields`: sort the fields by `place`, as Rust's `slice::sort_by`
does with `place`'s tuple order. -/
def orderFields (fields : List Field) (order : List String) : List Field :=
  fields.mergeSort (fun a b => leKey (place order a) (place order b))

/-- Promise: `place`'s order on fields is transitive. -/
theorem place_le_trans (order : List String) (a b c : Field)
    (h1 : leKey (place order a) (place order b) = true)
    (h2 : leKey (place order b) (place order c) = true) :
    leKey (place order a) (place order c) = true :=
  leKey_trans (place order a) (place order b) (place order c) h1 h2

/-- Promise: `place`'s order on fields is total. -/
theorem place_le_total (order : List String) (a b : Field) :
    (leKey (place order a) (place order b) || leKey (place order b) (place order a)) = true :=
  leKey_total (place order a) (place order b)

/-- Promise: `orderFields` puts the fields in the stated order. -/
theorem orderFields_sorted (fields : List Field) (order : List String) :
    List.Pairwise (fun a b => leKey (place order a) (place order b) = true)
      (orderFields fields order) :=
  List.sorted_mergeSort (place_le_trans order) (place_le_total order) fields

/-- Promise: `orderFields` changes only the order, never the fields. -/
theorem orderFields_perm (fields : List Field) (order : List String) :
    (orderFields fields order).Perm fields :=
  List.mergeSort_perm fields _

/-- Promise: a version whose fields already come in the stated order is left
as it is by `orderFields`. -/
theorem orderFields_of_in_order (fields : List Field) (order : List String)
    (h : List.Pairwise (fun a b => leKey (place order a) (place order b) = true) fields) :
    orderFields fields order = fields :=
  List.mergeSort_of_sorted h

/-- What `relate` does to a version's fields: add and fix up every relation's
fields, then place them in the stated order, when the record states anything
(relations or an order). A version with neither keeps the order its blocks
gave. -/
def restoreMetadata (fields : List Field) (relations : List Relation)
    (order : List String) : Option (List Field) :=
  match relateFields fields relations with
  | none => none
  | some fields' =>
    if relations.isEmpty ∧ order.isEmpty then some fields'
    else some (orderFields fields' order)

/-- The restore with `order_fields` dropped: only `relate_field` runs. -/
def restoreWithoutOrder (fields : List Field) (relations : List Relation) :
    Option (List Field) :=
  relateFields fields relations

/-- The restore with `relate_field` dropped: only `order_fields` runs. -/
def restoreWithoutAdding (fields : List Field) (order : List String) :
    Option (List Field) :=
  some (orderFields fields order)

/-- Promise: a relation field the merged version lacks, whose record carries
its shape, is added with its name, relation, primary flag and whole shape. -/
theorem relateField_adds_the_missing_field (fields : List Field) (r : Relation)
    (u : Uncarried) (absent : fields.any (fun f => f.name == r.name) = false)
    (shape : r.uncarried = some u) :
    relateField fields r = some (fields ++ [uncarriedField r u]) := by
  -- No field has the name, so the append branch runs with the shape.
  simp only [relateField, absent, Bool.false_eq_true, ite_false, shape, Option.some.injEq]

/-- Promise: a relation field the blocks rebuilt with an array flag false gets
the record's array flag true back when the record names the same collection
target (`relate_field` reconciles the array bit `reconcile_relation_array`
applies). -/
theorem relateField_restores_the_array_flag (fields : List Field) (r : Relation)
    (u : Uncarried) (shape : r.uncarried = some u)
    (id : Nat) (field : Field) (present : field ∈ fields)
    (name : field.name = r.name)
    (kind : field.kind = some (.collection id false))
    (recorded : u.target = .collection id true) (out : List Field)
    (relate : relateField fields r = some out) :
    ∃ f ∈ out, f.name = r.name ∧ f.kind = some (.collection id true) := by
  -- The field exists, so the merge branch runs on it and reconciles the flag.
  have existsName : fields.any (fun f => f.name == r.name) = true := by
    exact List.any_eq_true.mpr ⟨field, present, by simp [name]⟩
  have branch : relateField fields r =
      some (fields.map fun f => if f.name == r.name then mergeField f r else f) := by
    simp only [relateField, existsName, if_true]
  rw [branch] at relate
  simp only [Option.some.injEq] at relate
  subst out
  have hmem : mergeField field r ∈ fields.map fun f => if f.name == r.name then mergeField f r else f := by
    exact List.mem_map.mpr ⟨field, present, by simp [name]⟩
  refine ⟨mergeField field r, hmem, ?_, ?_⟩
  · simp [mergeField, shape, name]
  · simp [mergeField, shape, kind, recorded, reconcileTarget]

/-- Promise: after the restore, the version holds the relation field the
merged one lacked, with the record's relation name, primary flag, kind, CRDT
and numbered ID (`relate_field` is what adds it). -/
theorem restoreMetadata_has_the_uncarried_field (fields : List Field) (r : Relation)
    (u : Uncarried) (shape : r.uncarried = some u)
    (absent : fields.any (fun f => f.name == r.name) = false)
    (order : List String) (out : List Field)
    (restored : restoreMetadata fields [r] order = some out) :
    ∃ f ∈ out,
      f.name = r.name ∧
      f.relationName = some r.relationName ∧
      f.primary = r.primary ∧
      f.kind = some u.target ∧
      f.crdt = some u.crdt ∧
      f.id = u.id := by
  -- `relate_field` appends the field, and `order_fields` only reorders it.
  have added : relateFields fields [r] = some (fields ++ [uncarriedField r u]) := by
    simp only [relateFields, relateField_adds_the_missing_field fields r u absent shape]
  simp only [restoreMetadata, added, List.isEmpty_cons, Bool.false_eq_true, false_and,
    ite_false, Option.some.injEq] at restored
  subst out
  have hmem : uncarriedField r u ∈ orderFields (fields ++ [uncarriedField r u]) order :=
    (orderFields_perm (fields ++ [uncarriedField r u]) order).mem_iff.mpr
      (List.mem_append_right _ (by simp))
  exact ⟨uncarriedField r u, hmem, rfl, rfl, rfl, rfl, rfl, rfl⟩

/-- Promise: without `relate_field` (the adding step), a version missing the
record's relation field comes back without it: dropping `relate_field` from
`relate` breaks `restoreMetadata_has_the_uncarried_field`. -/
theorem restoreWithoutAdding_lacks_the_uncarried_field (fields : List Field)
    (r : Relation) (order : List String) (absent : ∀ f ∈ fields, f.name ≠ r.name)
    (out : List Field) (restored : restoreWithoutAdding fields order = some out) :
    ∀ f ∈ out, f.name ≠ r.name := by
  -- Sorting only permutes the fields the merge built.
  simp only [restoreWithoutAdding, Option.some.injEq] at restored
  subst out
  intro f hf
  have hmem := (orderFields_perm fields order).mem_iff.mp hf
  exact absent f hmem

/-- Promise: without `order_fields` (the ordering step), the version keeps the
order its blocks came in, which is not the record's: dropping `order_fields`
from `relate` breaks `orderFields_sorted`. -/
theorem restoreWithoutOrder_keeps_the_blocks_order :
    ∃ (fields : List Field) (order : List String) (out : List Field),
      restoreWithoutOrder fields [] = some out ∧
      ¬ List.Pairwise (fun a b => leKey (place order a) (place order b) = true) out := by
  -- The merge writes fields by name, so `_docID` can come after `name`; the
  -- record states `_docID` first. Without sorting, the order stays the
  -- blocks' and is not the stated one.
  let doc : Field := Field.mk "_docID" none false none none ""
  let name : Field := Field.mk "name" none false none none ""
  refine ⟨[name, doc], ["_docID", "name"], [name, doc], rfl, ?_⟩
  -- `name` is placed after `_docID`, yet it comes first in the list.
  decide

/-- Promise: the restore puts the version's fields in the record's stated
order: whatever fields the merge built and the record added, the result
compares nondecreasingly by `place`. -/
theorem restoreMetadata_sorted (fields : List Field) (relations : List Relation)
    (order : List String) (out : List Field)
    (restored : restoreMetadata fields relations order = some out)
    (stated : ¬ (relations.isEmpty ∧ order.isEmpty)) :
    List.Pairwise (fun a b => leKey (place order a) (place order b) = true) out := by
  -- The ordering branch ran, and `order_fields` sorts.
  simp only [restoreMetadata] at restored
  cases hrel : relateFields fields relations with
  | none => rw [hrel] at restored; cases restored
  | some fields' =>
    rw [hrel] at restored
    simp only [stated, ite_false, Option.some.injEq] at restored
    subst out
    exact orderFields_sorted fields' order

/-- Promise: the whole round trip the importer relies on. A record the
exporter wrote for a version with a relation field, read back through
`decodeVersion`, gives the relations and order the writer wrote; restoring
them onto the version whose blocks lack the secondary field adds that field
with the record's whole shape, and places the fields in the record's order. -/
theorem decodeVersion_encode_restores (fields : List Field) (set : Option SetBody)
    (r : Relation) (u : Uncarried) (order : List String)
    (shape : r.uncarried = some u)
    (absent : fields.any (fun f => f.name == r.name) = false)
    (orderNonEmpty : order ≠ []) (out : List Field)
    (restored : restoreMetadata fields [r] order = some out) :
    (decodeVersion (encode set [r] order)).2.1 = Read.value [r] ∧
    (decodeVersion (encode set [r] order)).2.2 = Read.value order ∧
    (∃ f ∈ out,
      f.name = r.name ∧
      f.relationName = some r.relationName ∧
      f.primary = r.primary ∧
      f.kind = some u.target ∧
      f.crdt = some u.crdt ∧
      f.id = u.id) ∧
    List.Pairwise (fun a b => leKey (place order a) (place order b) = true) out := by
  -- The record reads back as written, the add step is there with the shape,
  -- and the sort is the stated order.
  have readsRelations : (decodeVersion (encode set [r] order)).2.1 = Read.value [r] := by
    simp only [decodeVersion]
    exact decodeRelationList_encode_with set [r] order
  have readsOrder : (decodeVersion (encode set [r] order)).2.2 = Read.value order := by
    simp only [decodeVersion]
    exact decodeOrderOf_encode_with set r [] order orderNonEmpty
  refine ⟨readsRelations, readsOrder, ?_,
    restoreMetadata_sorted fields [r] order out restored (by simp)⟩
  exact restoreMetadata_has_the_uncarried_field fields r u shape absent order out restored

/-! ## 8. Version metadata the definition blocks do not carry -/

/-- A field default and array size, as the version record states them. -/
structure FieldMetadata where
  /-- The field's name. -/
  name : String
  /-- The default value's JSON text, when the field has one. -/
  defaultValue : Option String
  /-- The array-size constraint, zero when there is none. -/
  size : Nat
deriving Repr, DecidableEq

/-- One automatic embedding configuration, as the version record states it. -/
structure VectorEmbedding where
  /-- The field that receives the generated vectors. -/
  fieldName : String
  /-- The source fields used to build the embedding input. -/
  fields : List String
  /-- The embedding model. -/
  model : Option String
  /-- The embedding provider. -/
  provider : Option String
  /-- The optional template. -/
  template : Option String
  /-- The provider URL. -/
  url : Option String
  /-- The explicit input limit, when one is set. -/
  maxTokens : Option Nat
deriving Repr, DecidableEq

/-- Writing one field's metadata: the name, and the default and size only when
the field has one. -/
def encodeFieldMetadata (m : FieldMetadata) : Item :=
  .map <|
    [("name", .text m.name)] ++
      (match m.defaultValue with
       | none => []
       | some value => [("defaultValue", .text value)]) ++
      (match m.size with
       | 0 => []
       | size => [("size", .int (Int.ofNat size))])

/-- Writing one embedding configuration: the required field name, and every
optional attribute only when it carries a value. -/
def encodeEmbedding (e : VectorEmbedding) : Item :=
  .map <|
    [("fieldName", .text e.fieldName)] ++
      (match e.fields with
       | [] => []
       | fields => [("fields", .list (fields.map fun name => Item.text name))]) ++
      (match e.model with
       | none => []
       | some model => [("model", .text model)]) ++
      (match e.provider with
       | none => []
       | some provider => [("provider", .text provider)]) ++
      (match e.template with
       | none => []
       | some template => [("template", .text template)]) ++
      (match e.url with
       | none => []
       | some url => [("url", .text url)]) ++
      (match e.maxTokens with
       | none => []
       | some limit => [("maxTokens", .int (Int.ofNat limit))])

/-- The version metadata keys: the two flags only when true, and each list only
when nonempty, so a version without metadata writes the bytes it did before
these keys existed. -/
def encodeMetadataKeys (materialized embeddedOnly : Bool)
    (metadata : List FieldMetadata) (embeddings : List VectorEmbedding) : Record :=
  (if materialized then [("materialized", .bool true)] else []) ++
  (if embeddedOnly then [("embeddedOnly", .bool true)] else []) ++
  (if metadata = [] then [] else [("fieldMetadata", .list (metadata.map encodeFieldMetadata))]) ++
  (if embeddings = [] then [] else [("vectorEmbeddings", .list (embeddings.map encodeEmbedding))])

/-- Reading the optional `defaultValue`: absent is no default, a text value is
the default, and a `null` or non-text value is damage. -/
def defaultValueOf (fields : Record) : Option (Option String) :=
  match lookup "defaultValue" fields with
  | none => some none
  | some (.text value) => some (some value)
  | some _ => none

/-- Reading the optional `size`: absent is zero, a nonnegative integer is the
constraint, and anything else is damage. -/
def sizeOf (fields : Record) : Option Nat :=
  match lookup "size" fields with
  | none => some 0
  | some (.int (Int.ofNat size)) => some size
  | some _ => none

/-- Reading one field metadata map. -/
def decodeFieldMetadata : Item → Option FieldMetadata
  | .map fields =>
    match lookup "name" fields with
    | some (.text name) =>
      match defaultValueOf fields, sizeOf fields with
      | some defaultValue, some size => some { name, defaultValue, size }
      | _, _ => none
    | _ => none
  | _ => none

/-- Reading an optional text field: absent is the empty string, text is the
value, and a `null` or other value is damage. -/
def optionalText (fields : Record) (key : String) : Option (Option String) :=
  match lookup key fields with
  | none => some none
  | some (.text value) => some (some value)
  | some _ => none

/-- Reading an embedding's source field list: absent is empty, a list must hold
names, and a `null` is damage. -/
def embeddingFieldsOf (fields : Record) : Option (List String) :=
  match lookup "fields" fields with
  | none => some []
  | some .null => none
  | some (.list items) => decodeNames items
  | some _ => none

/-- Reading an embedding's optional input limit: absent is none, a nonnegative
integer is a limit, and a `null` or other value is damage. -/
def maxTokensOf (fields : Record) : Option (Option Nat) :=
  match lookup "maxTokens" fields with
  | none => some none
  | some (.int (Int.ofNat limit)) => some (some limit)
  | some _ => none

/-- Reading one embedding configuration. -/
def decodeEmbedding : Item → Option VectorEmbedding
  | .map fields =>
    match lookup "fieldName" fields with
    | some (.text fieldName) =>
      match embeddingFieldsOf fields, optionalText fields "model",
          optionalText fields "provider", optionalText fields "template",
          optionalText fields "url", maxTokensOf fields with
      | some fields, some model, some provider, some template, some url, some maxTokens =>
        some
          { fieldName
          , fields
          , model := model
          , provider := provider
          , template := template
          , url := url
          , maxTokens := maxTokens }
      | _, _, _, _, _, _ => none
    | _ => none
  | _ => none

/-- Reading a list of field metadata maps; a `null` names no list. -/
def decodeMetadataList : Item → Option (List FieldMetadata)
  | .null => none
  | .list items => items.mapM decodeFieldMetadata
  | _ => none

/-- Reading a list of embedding maps; a `null` names no list. -/
def decodeEmbeddingList : Item → Option (List VectorEmbedding)
  | .null => none
  | .list items => items.mapM decodeEmbedding
  | _ => none

/-- Reading a metadata list key: absent is the empty list, a `null` or damaged
list is refused, and a valid list is the value. -/
def readMetadataList (fields : Record) : Read (List FieldMetadata) :=
  match lookup "fieldMetadata" fields with
  | none => Read.value []
  | some .null => Read.refused
  | some item =>
    match decodeMetadataList item with
    | some value => Read.value value
    | none => Read.refused

/-- Reading an embedding list key, with the same absent-is-empty rule. -/
def readEmbeddingList (fields : Record) : Read (List VectorEmbedding) :=
  match lookup "vectorEmbeddings" fields with
  | none => Read.value []
  | some .null => Read.refused
  | some item =>
    match decodeEmbeddingList item with
    | some value => Read.value value
    | none => Read.refused

/-- Reading a boolean flag written only when true: absent is false, a boolean
is the flag, and a `null` or other value is damage. -/
def readFlag (fields : Record) (key : String) : Read Bool :=
  match lookup key fields with
  | none => Read.value false
  | some (.bool value) => Read.value value
  | some _ => Read.refused

/-- Reading every metadata key from a version record. -/
def decodeVersionMetadata (fields : Record) :
    Read Bool × Read Bool × Read (List FieldMetadata) × Read (List VectorEmbedding) :=
  (readFlag fields "materialized", readFlag fields "embeddedOnly",
    readMetadataList fields, readEmbeddingList fields)

/-- Promise: a key the metadata readers look for is absent from the set,
relations and order fields, so an older record reads as not having it. -/
private theorem lookup_base_absent
    (set : Option SetBody) (relations : List Relation) (order : List String)
    (key : String) (hset : ("collectionSet" : String) ≠ key)
    (hrel : ("relations" : String) ≠ key) (horder : ("fieldOrder" : String) ≠ key) :
    lookup key (encode set relations order) = none := by
  -- Every base field has a name other than the metadata key.
  cases set with
  | none =>
    cases relations with
    | nil => simp [encode, lookup]
    | cons relation rest =>
      cases order with
      | nil => simp [encode, lookup, hrel]
      | cons name names => simp [encode, lookup, hrel, horder]
  | some body =>
    cases relations with
    | nil => simp [encode, lookup, hset]
    | cons relation rest =>
      cases order with
      | nil => simp [encode, lookup, hset, hrel]
      | cons name names => simp [encode, lookup, hset, hrel, horder]

/-- Promise: a list of names written as text reads back in order. -/
private theorem decodeNames_map_text (names : List String) :
    decodeNames (names.map Item.text) = some names := by
  -- One name at a time.
  induction names with
  | nil => rfl
  | cons name rest ih => simp [decodeNames, ih]

/-- Promise: field metadata round-trips: the name, the optional default, and
the size read back as written. -/
theorem decodeFieldMetadata_encode (m : FieldMetadata) :
    decodeFieldMetadata (encodeFieldMetadata m) = some m := by
  -- Each optional key is omitted at its default and present otherwise.
  cases m with
  | mk name defaultValue size =>
    cases defaultValue <;> by_cases emptySize : size = 0 <;>
      simp [encodeFieldMetadata, decodeFieldMetadata, defaultValueOf, sizeOf, lookup, emptySize]

/-- Promise: an embedding configuration round-trips: every optional attribute
reads back as the writer wrote it. -/
theorem decodeEmbedding_encode (e : VectorEmbedding) :
    decodeEmbedding (encodeEmbedding e) = some e := by
  -- Split the optional attributes and let each branch simplify.
  cases e with
  | mk fieldName fields model provider template url maxTokens =>
    cases fields <;> cases model <;> cases provider <;> cases template <;> cases url <;>
      cases maxTokens <;> simp [encodeEmbedding, decodeEmbedding, embeddingFieldsOf,
        optionalText, maxTokensOf, decodeNames, decodeNames_map_text, lookup]

/-- Promise: every field metadata map in a written list reads back as itself,
in order. -/
private theorem mapM_encodeFieldMetadata (metadata : List FieldMetadata) :
    List.mapM decodeFieldMetadata (metadata.map encodeFieldMetadata) = some metadata := by
  -- One metadata map at a time.
  induction metadata with
  | nil => rfl
  | cons item rest ih =>
    simp only [List.map_cons, List.mapM_cons, decodeFieldMetadata_encode]
    simp [ih]

/-- Promise: every embedding map in a written list reads back as itself, in
order. -/
private theorem mapM_encodeEmbedding (embeddings : List VectorEmbedding) :
    List.mapM decodeEmbedding (embeddings.map encodeEmbedding) = some embeddings := by
  -- One embedding map at a time.
  induction embeddings with
  | nil => rfl
  | cons item rest ih =>
    simp only [List.map_cons, List.mapM_cons, decodeEmbedding_encode]
    simp [ih]

/-- Promise: the metadata and embedding lists round-trip in order. -/
theorem decodeMetadataList_encode (metadata : List FieldMetadata) :
    decodeMetadataList (.list (metadata.map encodeFieldMetadata)) = some metadata := by
  -- Induction over the list and the item proof.
  simp [decodeMetadataList, mapM_encodeFieldMetadata]

/-- Promise: the embedding list round-trips in order. -/
theorem decodeEmbeddingList_encode (embeddings : List VectorEmbedding) :
    decodeEmbeddingList (.list (embeddings.map encodeEmbedding)) = some embeddings := by
  -- Induction over the list and the item proof.
  simp [decodeEmbeddingList, mapM_encodeEmbedding]

/-- Promise: absent metadata keys read as their defaults and are not damage. -/
theorem readMetadata_absent (fields : Record) (noMaterialized : lookup "materialized" fields = none)
    (noEmbedded : lookup "embeddedOnly" fields = none)
    (noMetadata : lookup "fieldMetadata" fields = none)
    (noEmbeddings : lookup "vectorEmbeddings" fields = none) :
    (decodeVersionMetadata fields).1 = Read.value false ∧
    (decodeVersionMetadata fields).2.1 = Read.value false ∧
    (decodeVersionMetadata fields).2.2.1 = Read.value [] ∧
    (decodeVersionMetadata fields).2.2.2 = Read.value [] := by
  -- Every reader takes the absent branch.
  simp [decodeVersionMetadata, readFlag, readMetadataList, readEmbeddingList,
    noMaterialized, noEmbedded, noMetadata, noEmbeddings]

/-- Promise: metadata and embedding lists round-trip through the full record,
while relations, set and order keep reading as before. -/
theorem decodeVersionMetadata_encode (set : Option SetBody) (relations : List Relation)
    (order : List String) (materialized embeddedOnly : Bool)
    (metadata : List FieldMetadata) (embeddings : List VectorEmbedding) :
    let record := encodeMetadataKeys materialized embeddedOnly metadata embeddings ++
      encode set relations order
    (decodeVersionMetadata record).1 = Read.value materialized ∧
    (decodeVersionMetadata record).2.1 = Read.value embeddedOnly ∧
    (decodeVersionMetadata record).2.2.1 = Read.value metadata ∧
    (decodeVersionMetadata record).2.2.2 = Read.value embeddings := by
  -- Each new key is read from the prefix; the relation keys follow it.
  have noMaterialized : lookup "materialized" (encode set relations order) = none :=
    lookup_base_absent set relations order "materialized" (by decide) (by decide) (by decide)
  have noEmbedded : lookup "embeddedOnly" (encode set relations order) = none :=
    lookup_base_absent set relations order "embeddedOnly" (by decide) (by decide) (by decide)
  have noMetadata : lookup "fieldMetadata" (encode set relations order) = none :=
    lookup_base_absent set relations order "fieldMetadata" (by decide) (by decide) (by decide)
  have noEmbeddings : lookup "vectorEmbeddings" (encode set relations order) = none :=
    lookup_base_absent set relations order "vectorEmbeddings" (by decide) (by decide) (by decide)
  cases materialized <;> cases embeddedOnly <;>
    by_cases hMetadata : metadata = [] <;> by_cases hEmbeddings : embeddings = [] <;>
    simp [decodeVersionMetadata, encodeMetadataKeys, readFlag, readMetadataList,
      readEmbeddingList, decodeMetadataList_encode, decodeEmbeddingList_encode, lookup,
      noMaterialized, noEmbedded, noMetadata, noEmbeddings, hMetadata, hEmbeddings]

/-- Promise: an explicit `null` default value or token limit is damage, never
read as absent. -/
theorem null_metadata_is_refused :
    decodeFieldMetadata (.map [("name", .text "name"), ("defaultValue", .null)]) = none ∧
    decodeEmbedding (.map [("fieldName", .text "name_v"), ("maxTokens", .null)]) = none := by
  -- Both readers refuse a `null` where an optional value may be absent.
  simp [decodeFieldMetadata, defaultValueOf, decodeEmbedding, optionalText, maxTokensOf,
    lookup]

end BackupVersionState
-- In car_import/state.rs apply_metadata replaces an import-owned snapshot.
-- A field absent from the sparse list loses both its default and size.
namespace BackupReplacement
abbrev Settings := Option String × Nat -- JSON default and size bound.
def restore (owned : Bool) (old : Settings) (entry : Option Settings) : Settings :=
  if owned then entry.getD (none, 0) else old -- Operators keep their settings.
-- A later omission clears even a value installed by an earlier file.
theorem omission_clears (old : Settings) (entry : Option Settings) :
    restore true (restore true old entry) none = (none, 0) := rfl
-- No import can overwrite the operator's choice.
theorem operator_kept (old : Settings) (entry : Option Settings) :
    restore false old entry = old := rfl
-- In car_import/state.rs chunk_bytes reads both forms of a WASM chunk.
inductive Chunk where
  | bare (bytes : List UInt8) -- A Rust byte string.
  | wrapped (bytes : List UInt8) -- Go's wasmBytes map.
def payload : Chunk → List UInt8
  | .bare bytes => bytes -- Use the bytes directly.
  | .wrapped bytes => bytes -- Remove only the wrapper.
-- Mixed chunks give the same module in the order its links name them.
theorem mixed_chunks (a b : List UInt8) :
    ([Chunk.wrapped a, Chunk.bare b].flatMap payload) = a ++ b := by
  simp [payload] -- Unwrap before joining the pieces.
-- verified_config checks the original bytes, never a normalized argument.
def accept (cid : List UInt8 → Nat) (wire : List UInt8) (expected : Nat) : Option Nat :=
  if cid wire = expected then some expected else none -- A mismatch refuses the file.
-- The registered ID stays the source ID even when re-encoding would change it.
theorem wire_id (cid : List UInt8 → Nat) (wire normalized : List UInt8)
    (different : cid wire ≠ cid normalized) :
    accept cid wire (cid wire) = some (cid wire) ∧ accept cid wire (cid normalized) = none := by
  simp [accept, different] -- Only the original bytes pass the check.
end BackupReplacement
