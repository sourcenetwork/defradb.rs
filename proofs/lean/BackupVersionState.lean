/-!
# BackupVersionState: a version's set and its relations read back as written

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
  (`lookup_field_order_after_relations`).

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
file's `CollectionSetRef`, `RelationField`, `UncarriedField` and `FieldTarget`
are the shapes this model restates, and its `absent_or` deserializer is the
refusal of an explicit `null` that `decodeSet_null` and `decodeRelation_null_shape`
prove; the `skip_serializing_if` attributes on those fields are
`encode_set_only_for_a_member` and `encode_relations_only_when_present`. The
exporter that fills them is `versions` and `relations` in
`crates/database/db/src/backup/car_export/state.rs`; the importer that applies
them is `relate` and `relate_field` in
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
deriving Repr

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
deriving Repr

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
deriving Repr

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

end BackupVersionState
