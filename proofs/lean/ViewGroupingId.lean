import ViewBytes
import ViewCid

/-
# ViewGroupingId: the grouping ID's input names exactly one group

The story, in plain words. A view puts its outputs into input groups. Each group has a kind
and a key: a group of one source document keyed by its docID, a root, a host, a tuple of
hosts, `groupBy` values, the bytes a lens's `group` export returned, or the view's collection.
The group's grouping ID is `SHA-256(kind tag ‖ key bytes)`, with one tag byte per kind:

| Tag | Kind | Key bytes |
| 0x00 | Source document | the docID's 16 UUID bytes |
| 0x01 | Root | the root's 16 docID bytes |
| 0x02 | Host | the host's 16 docID bytes |
| 0x03 | Host tuple | per host, in query order: 0x01 and its 16 docID bytes, or 0x00 when missing |
| 0x04 | Group key | each `groupBy` value in the typed, self-delimiting index-key encoding |
| 0x05 | Lens function | the `group` export's bytes, as they are, hashed last |
| 0x06 | Collection | the binary bytes of the view's collection ID CID |

What can go wrong: two different groups giving the same hash input. Then, however good the
hash, they share a grouping ID, and one group's view items, head key and position keys
overwrite the other's. What must never happen, and is proved here: two different (kind, key)
pairs never give the same input bytes. A reader takes the input apart again: the tag says the
kind, and the key's bytes read back to the key. So, with a hash that has no collisions, the
grouping ID names exactly one group.

SHA-256 is not modelled. It is a parameter `sha`, and its collision resistance is a hypothesis
of the theorem that uses it (`groupingId_injective`), never an axiom. The `groupBy` value
encoding is a parameter too, and what this proof needs of it is a hypothesis, the contract of
`crates/engine/storage/src/encoding/` and `crates/engine/storage/src/field_value.rs`: given
the field kind, a value of that kind is read back whatever follows it. The bytes alone do not
say the kind: a `String` and a `Bytes` with the same contents encode alike, and the Rust
decoder tells them apart only by the `FieldKind` it is given. So the reader here takes a kind
too. Under one view definition each `groupBy` position reads one field, so its kind is fixed:
the definition's list of `groupBy` kinds (`kinds`) says how to read a group key, and a group
key is well-formed when each value has its position's kind (`Fits`). Injectivity is proved
for well-formed groups.

Rust this stands for:
- planned: `db::view::grouping` (planned) `GroupKey`, `grouping_id`
  (planned) and the header's `kind`/`key` decoding (planned);
- `crates/engine/storage/src/field_value.rs` and `crates/engine/storage/src/encoding/`:
  the `groupBy` value encoding (`encValue`, `readValue` here);
- `crates/foundation/defra-core/src/block.rs` `generate_cid_from_bytes`: SHA-256, as for CIDs.

The RED witnesses at the end show each part of the encoding is needed: without the tag a
group of one and a root group of the same document collide; without the 0x00 slot for a
missing host, two different tuples collide; without self-delimiting values, two different
`groupBy` lists collide; and without the kind, no reader can read back both a `String` and a
`Bytes` that encode alike (`red_kind_free_reader_impossible`).
-/
namespace ViewGroupingId

open ViewBytes ViewCid

-- A docID's 16 UUID bytes.
abbrev DocId := Fixed 16

-- A group's kind and key. `Value` is a `groupBy` field's value.
inductive GroupKey (Value : Type) where
  -- A group of one source document.
  | source (doc : DocId)
  -- The root of a query with relations and no aggregates.
  | root (doc : DocId)
  -- The one host an aggregate hangs off.
  | host (doc : DocId)
  -- Several hosts, in query order; `none` for a host that is missing.
  | hostTuple (slots : List (Option DocId))
  -- The `groupBy` values, in the query's `groupBy` order.
  | groupKey (values : List Value)
  -- The bytes a lens's `group` export returned.
  | lensFn (bytes : Bytes)
  -- The view's collection ID, for an All-scope view.
  | collection (cid : CidBin)

-- One slot of a host tuple: 0x00 for a missing host, else 0x01 and the docID.
def writeSlot : Option DocId → Bytes
  -- Missing host: one byte.
  | none => [0]
  -- Present host: a marker and its 16 bytes.
  | some d => 1 :: d.val

-- Read one slot of a host tuple.
def readSlot : Bytes → Option (Option DocId × Bytes)
  -- No bytes: no slot.
  | [] => none
  -- The marker says which.
  | b :: r =>
    -- 0x00: a missing host.
    if b = 0 then some (none, r)
    -- 0x01: a host's 16 docID bytes follow.
    else if b = 1 then
      match readFixed 16 r with
      -- The 16 bytes are there.
      | some (d, r') => some (some d, r')
      -- They are not.
      | none => none
    -- Any other marker: not a slot.
    else none

-- A slot reads back, whatever follows it.
theorem readSlot_append (s : Option DocId) (rest : Bytes) :
    readSlot (writeSlot s ++ rest) = some (s, rest) := by
  -- A missing host or a present one.
  cases s with
  -- 0x00, read as missing.
  | none => simp [writeSlot, readSlot]
  -- 0x01 and 16 bytes, read as that host.
  | some d => simp [writeSlot, readSlot, readFixed_append d rest]

-- The slot reader is a reader for the slot writer.
theorem slot_reads : Reads writeSlot readSlot := readSlot_append

-- A slot is never empty.
theorem writeSlot_ne_nil (s : Option DocId) : writeSlot s ≠ [] := by
  -- Both kinds of slot start with a marker byte.
  cases s <;> simp [writeSlot]

section
-- The `groupBy` field kinds and values. The encoding writes a value without its kind; the
-- reader is told the kind, as the Rust decoder is told the field's `FieldKind`.
variable {Kind Value : Type} (encValue : Value → Bytes)
  (readValue : Kind → Bytes → Option (Value × Bytes))

-- Whether each value has its position's kind, given which values a kind has (`ofKind`).
def Fits (ofKind : Kind → Value → Prop) : List Kind → List Value → Prop
  -- No positions, no values.
  | [], [] => True
  -- A position and a value: the value has the kind, and the rest fit.
  | k :: ks, v :: vs => ofKind k v ∧ Fits ofKind ks vs
  -- More positions than values, or more values than positions.
  | _, _ => False

-- Read one value per kind, in order, and require the key to end there.
def readTyped : List Kind → Bytes → Option (List Value)
  -- No positions left: the key must have ended.
  | [], [] => some []
  -- No positions left but bytes left: not a group key of this definition.
  | [], _ :: _ => none
  -- Read a value of the next kind, then the rest.
  | k :: ks, b =>
    match readValue k b with
    -- The value is there: put it in front of the rest.
    | some (v, rest) => (readTyped ks rest).map (v :: ·)
    -- It is not.
    | none => none

-- The kind tag of each kind.
def kindTag : GroupKey Value → Nat
  -- 0x00.
  | .source _ => 0
  -- 0x01.
  | .root _ => 1
  -- 0x02.
  | .host _ => 2
  -- 0x03.
  | .hostTuple _ => 3
  -- 0x04.
  | .groupKey _ => 4
  -- 0x05.
  | .lensFn _ => 5
  -- 0x06.
  | .collection _ => 6

-- The key bytes of each kind, as the header's `key` field holds them.
def keyBytes : GroupKey Value → Bytes
  -- The docID's 16 bytes.
  | .source d => d.val
  -- The root's 16 bytes.
  | .root d => d.val
  -- The host's 16 bytes.
  | .host d => d.val
  -- One slot per host, one after another.
  | .hostTuple slots => writeAll writeSlot slots
  -- Each value's encoding, one after another.
  | .groupKey values => writeAll encValue values
  -- The lens bytes as they are.
  | .lensFn bytes => bytes
  -- The collection ID's binary CID.
  | .collection c => c.bytes

-- The grouping ID's input: the tag byte, then the key bytes.
def input (k : GroupKey Value) : Bytes := kindTag k :: keyBytes encValue k

-- Read exactly `n` bytes, with nothing after them.
def readExact (n : Nat) (key : Bytes) : Option (Fixed n) :=
  -- Read the bytes, and require the key to end there.
  match readFixed n key with
  -- Exactly `n` bytes.
  | some (d, []) => some d
  -- Too few or too many.
  | _ => none

-- The definition's `groupBy` kinds, in the query's `groupBy` order.
variable (kinds : List Kind)

-- Read a key back, given its kind tag. The key is the whole rest of the input.
def readKey (tag : Nat) (key : Bytes) : Option (GroupKey Value) :=
  -- 0x00: a docID.
  if tag = 0 then (readExact 16 key).map .source
  -- 0x01: a docID.
  else if tag = 1 then (readExact 16 key).map .root
  -- 0x02: a docID.
  else if tag = 2 then (readExact 16 key).map .host
  -- 0x03: slots until the key ends.
  else if tag = 3 then (readAll readSlot key.length key).map .hostTuple
  -- 0x04: one value per `groupBy` kind, and then the key ends.
  else if tag = 4 then (readTyped readValue kinds key).map .groupKey
  -- 0x05: the bytes as they are; nothing follows them, so they need no length.
  else if tag = 5 then some (.lensFn key)
  -- 0x06: one CID, and nothing after it.
  else if tag = 6 then
    match readCid key with
    -- A CID that ends the key.
    | some (c, []) => some (.collection c)
    -- Anything else.
    | _ => none
  -- No other tag is a kind.
  else none

-- Read a grouping ID's input back: its first byte is the tag.
def readInput : Bytes → Option (GroupKey Value)
  -- No bytes: no tag.
  | [] => none
  -- The tag, then the key.
  | tag :: key => readKey readValue kinds tag key

-- Reading 16 docID bytes with nothing after them gives the docID.
theorem readExact_self {n : Nat} (d : Fixed n) : readExact n d.val = some d := by
  -- The fixed reader leaves nothing.
  simp [readExact, readFixed_self d]

-- Reading back every value list: needs the values' encoding to be self-delimiting and nonempty.
theorem readAll_self {α : Type} {w : α → Bytes} {rd : Bytes → Option (α × Bytes)}
    (h : Reads w rd) (hne : ∀ x, w x ≠ []) (xs : List α) :
    readAll rd (writeAll w xs).length (writeAll w xs) = some xs :=
  -- One step per byte is enough.
  readAll_writeAll h hne xs _ (Nat.le_refl _)

-- Which values each kind has.
variable (ofKind : Kind → Value → Prop)

-- What the `groupBy` encoding must give: told the kind, a value of that kind is read back
-- whatever follows it.
variable (hv : ∀ k v rest, ofKind k v → readValue k (encValue v ++ rest) = some (v, rest))

include hv in
-- Values that fit the kinds, written one after another, read back as those values.
theorem readTyped_writeAll : ∀ (ks : List Kind) (vs : List Value), Fits ofKind ks vs →
    readTyped readValue ks (writeAll encValue vs) = some vs
  -- No positions, no values: no bytes, read as no values.
  | [], [], _ => by simp [writeAll, readTyped]
  -- A position and a value: read the value under its kind, then the rest.
  | k :: ks, v :: vs, ⟨hk, hf⟩ => by
    -- The value reads back with the rest's bytes after it, and the rest reads back.
    simp [writeAll, readTyped, hv k v _ hk, readTyped_writeAll ks vs hf]
  -- Lengths that differ never fit.
  | [], _ :: _, h => h.elim
  -- Lengths that differ never fit.
  | _ :: _, [], h => h.elim

-- A group is well-formed under the definition: a group key's values fit its kinds.
def WellFormed : GroupKey Value → Prop
  -- A group key: each value has its position's kind.
  | .groupKey vs => Fits ofKind kinds vs
  -- Every other kind of key is always well-formed.
  | _ => True

include hv in
-- Every well-formed key reads back under its own tag.
theorem readKey_keyBytes (k : GroupKey Value) (wf : WellFormed kinds ofKind k) :
    readKey readValue kinds (kindTag k) (keyBytes encValue k) = some k := by
  -- One kind at a time.
  cases k with
  -- A docID, under 0x00.
  | source d => simp [kindTag, keyBytes, readKey, readExact_self d]
  -- A docID, under 0x01.
  | root d => simp [kindTag, keyBytes, readKey, readExact_self d]
  -- A docID, under 0x02.
  | host d => simp [kindTag, keyBytes, readKey, readExact_self d]
  -- The slots, under 0x03.
  | hostTuple s => simp [kindTag, keyBytes, readKey, readAll_self slot_reads writeSlot_ne_nil s]
  -- The values, under 0x04.
  | groupKey vs =>
    simp [kindTag, keyBytes, readKey, readTyped_writeAll encValue readValue ofKind hv kinds vs wf]
  -- The bytes, under 0x05.
  | lensFn b => simp [kindTag, keyBytes, readKey]
  -- The CID, under 0x06.
  | collection c => simp [kindTag, keyBytes, readKey, readCid_self c]

include hv in
-- A well-formed group's input reads back to its kind and key.
theorem readInput_input (k : GroupKey Value) (wf : WellFormed kinds ofKind k) :
    readInput readValue kinds (input encValue k) = some k := by
  -- The first byte is the tag; the rest is the key.
  simp only [input, readInput]
  -- And the key reads back under its tag.
  exact readKey_keyBytes encValue readValue kinds ofKind hv k wf

include hv in
-- Two different well-formed groups never give the same input bytes.
theorem input_injective {a b : GroupKey Value} (wa : WellFormed kinds ofKind a)
    (wb : WellFormed kinds ofKind b) (e : input encValue a = input encValue b) : a = b := by
  -- Read the first input back.
  have ha := readInput_input encValue readValue kinds ofKind hv a wa
  -- It is the second input, which reads back to the second group.
  rw [e, readInput_input encValue readValue kinds ofKind hv b wb] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

-- Two inputs with different tags differ in their first byte.
theorem input_tag_differs {a b : GroupKey Value} (h : kindTag a ≠ kindTag b) :
    input encValue a ≠ input encValue b := by
  -- Equal inputs would have equal first bytes.
  intro e
  -- Compare first bytes.
  exact h (List.cons.inj e).1

-- The hash, as a parameter: SHA-256 in the code, any function here.
variable {Digest : Type} (sha : Bytes → Digest)

-- The grouping ID: the hash of the input.
def groupingId (k : GroupKey Value) : Digest := sha (input encValue k)

-- A group's grouping ID depends only on its kind and key: every node derives the same one.
theorem groupingId_deterministic {a b : GroupKey Value} (h : a = b) :
    groupingId encValue sha a = groupingId encValue sha b := by
  -- Same group, same input, same hash.
  rw [h]

include hv in
-- With a hash that has no collisions, a grouping ID names exactly one well-formed group.
theorem groupingId_injective (hsha : ∀ x y, sha x = sha y → x = y) {a b : GroupKey Value}
    (wa : WellFormed kinds ofKind a) (wb : WellFormed kinds ofKind b)
    (e : groupingId encValue sha a = groupingId encValue sha b) : a = b :=
  -- Equal hashes mean equal inputs, and equal inputs mean equal groups.
  input_injective encValue readValue kinds ofKind hv wa wb (hsha _ _ e)

end

/-! ## RED witnesses: each part of the encoding is needed -/

-- RED (no tag): without the tag byte, a group of one and a root group of the same document
-- give the same bytes, so they would share a grouping ID.
theorem red_untagged_kinds_collide (d : DocId) :
    keyBytes (Value := Nat) (fun _ => []) (.source d) =
      keyBytes (Value := Nat) (fun _ => []) (.root d) := rfl

-- A slot writer that writes nothing for a missing host.
def writeSlotNoMarker : Option DocId → Bytes
  -- Missing host: nothing.
  | none => []
  -- Present host: its bytes, with no marker.
  | some d => d.val

-- RED (no slot for a missing host): (missing, d) and (d, missing) give the same bytes,
-- so a book with no author and a book with no publisher could share a group.
theorem red_unmarked_slots_collide (d : DocId) :
    writeAll writeSlotNoMarker [none, some d] = writeAll writeSlotNoMarker [some d, none] := by
  -- Both are the docID's bytes.
  simp [writeAll, writeSlotNoMarker]

-- The same tuples with the 0x00 and 0x01 slots are different bytes.
theorem green_marked_slots_differ (d : DocId) :
    writeAll writeSlot [none, some d] ≠ writeAll writeSlot [some d, none] := by
  -- The first bytes are 0x00 and 0x01.
  simp [writeAll, writeSlot]

-- RED (values not self-delimiting): written as raw bytes, the `groupBy` lists ("ab", "c")
-- and ("a", "bc") give the same bytes, so two different groups would collide.
theorem red_raw_values_collide :
    writeAll (fun s : Bytes => s) [[97, 98], [99]] = writeAll (fun s : Bytes => s) [[97], [98, 99]] :=
  -- Both are "abc".
  rfl

-- A `groupBy` value as the storage codec sees it: a `String` or a `Bytes`, both written as
-- their bytes (`06 78 00 01` for "x" and b"x", ascending).
inductive TextOrBytes where
  -- A string's UTF-8 bytes.
  | str (b : Bytes)
  -- Raw bytes.
  | bytes (b : Bytes)

-- The two kinds, as the field's `FieldKind` says.
inductive TextOrBytesKind where
  -- A string field.
  | str
  -- A bytes field.
  | bytes

-- The storage encoding of "x" (0x78) as a string or as bytes: the same four bytes.
def encodeX : TextOrBytes → Bytes
  -- A string: the bytes encoding marker, the byte, the terminator.
  | .str b => 6 :: b ++ [0, 1]
  -- Bytes: exactly the same.
  | .bytes b => 6 :: b ++ [0, 1]

-- RED (no kind): `String("x")` and `Bytes(b"x")` give the same bytes, so a reader told no kind
-- cannot read both back: whatever it returns for those bytes, one of the two is wrong.
theorem red_kind_free_reader_impossible (rd : Bytes → Option (TextOrBytes × Bytes)) :
    ¬ (rd (encodeX (.str [120])) = some (.str [120], []) ∧
       rd (encodeX (.bytes [120])) = some (.bytes [120], [])) := by
  -- Suppose a reader read back both.
  rintro ⟨h1, h2⟩
  -- The two inputs are the same bytes, so its two answers are one answer.
  have h : rd (encodeX (.str [120])) = rd (encodeX (.bytes [120])) := rfl
  -- But one answer is a string and the other bytes.
  rw [h1, h2] at h
  -- A string is not bytes.
  simp at h

-- GREEN: told the kind, a reader reads the same bytes back as the value of that kind.
def readX : TextOrBytesKind → Bytes → Option (TextOrBytes × Bytes)
  -- A string field: the bytes are a string.
  | .str, 6 :: b :: 0 :: 1 :: rest => some (.str [b], rest)
  -- A bytes field: the bytes are bytes.
  | .bytes, 6 :: b :: 0 :: 1 :: rest => some (.bytes [b], rest)
  -- Anything else is not a one-byte value.
  | _, _ => none

-- The same four bytes read as "x" under a string kind and as b"x" under a bytes kind.
theorem green_kind_reader_reads_both :
    readX .str (encodeX (.str [120])) = some (.str [120], []) ∧
      readX .bytes (encodeX (.bytes [120])) = some (.bytes [120], []) := by
  -- Each side computes to its value.
  exact ⟨rfl, rfl⟩

end ViewGroupingId
