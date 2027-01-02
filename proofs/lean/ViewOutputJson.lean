import ViewBlockEncoding

/-
# ViewOutputJson: every view item a node takes holds an output a query can return

The story, in plain words. A query returns a view's output as JSON. A view item holds that
output as DAG-CBOR, which can say two things JSON cannot: a byte string, and a link to a
block. No node writes either, since it makes an output from JSON. But an item can come from
a peer, and a peer can send anything.

Who acts: a peer that sends an item, and a node that receives it and later answers queries.

What must never happen: the node takes an item, and then every query of the view fails,
because the output has no JSON. So reading an output from bytes refuses a byte string or a
link, at any depth.

The proofs here:
- the check passes exactly the values that have a JSON form (`isJson_iff`), so it refuses
  nothing a query could return;
- the output of an item the receiver takes has a JSON form (`taken_has_json`);
- the receiver still takes every item a node writes (`takes_what_is_written`);
- RED: without the check, the receiver takes an item whose output holds a byte string
  (`red_unchecked_takes_bytes`) or a link (`red_unchecked_takes_link`), and neither has a
  JSON form.

Rust this stands for:
- `crates/foundation/defra-core/src/view_block/output.rs` `OutputDocument::from_entries` with
  `check_json` (`isJson`), `OutputDocument::to_json` (`toJson`), which gives up on a byte
  string and on a link, and `OutputDocument::from_json`, which makes neither;
- `crates/foundation/defra-core/src/view_block/item.rs` `ViewItem::accept` (`takeItem`).
-/
namespace ViewOutputJson

open ViewBytes ViewCid ViewBlockEncoding

-- A JSON value. Its numbers keep the two kinds a view block tells apart.
inductive Json where
  -- A whole number, zero or above.
  | uint (n : U64)
  -- The negative whole number `-1 - n`.
  | nint (n : Fin (2 ^ 63))
  -- Any other number.
  | float (f : Float64)
  -- True or false.
  | bool (b : Bool)
  -- A string.
  | text (t : Text)
  -- Null.
  | null
  -- An array.
  | array (items : List Json)
  -- An object.
  | object (entries : List (Text × Json))

mutual
-- The check: no byte string and no link, at any depth.
def isJson : Cbor → Bool
  -- A byte string is refused.
  | .bytes _ => false
  -- A link is refused.
  | .cid _ => false
  -- An array: every item must pass.
  | .array items => allJson items
  -- A map: every value must pass.
  | .map es => entriesJson es
  -- Any other value passes.
  | _ => true
-- Every value of a list passes.
def allJson : List Cbor → Bool
  -- None: nothing to refuse.
  | [] => true
  -- The first and the rest.
  | v :: rest => isJson v && allJson rest
-- Every value of a map's entries passes.
def entriesJson : List (Text × Cbor) → Bool
  -- None: nothing to refuse.
  | [] => true
  -- The first value and the rest.
  | (_, v) :: rest => isJson v && entriesJson rest
end

mutual
-- What a query returns for a value, or nothing when JSON cannot say it.
def toJson : Cbor → Option Json
  -- The plain values stay what they are.
  | .uint n => some (.uint n)
  | .nint n => some (.nint n)
  | .float f => some (.float f)
  | .bool b => some (.bool b)
  | .text t => some (.text t)
  | .null => some .null
  -- JSON has no byte string.
  | .bytes _ => none
  -- JSON has no link.
  | .cid _ => none
  -- An array, when every item has a JSON form.
  | .array items => (listJson items).map .array
  -- A map, when every value has a JSON form.
  | .map es => (objectJson es).map .object
-- The JSON forms of a list, or nothing when one has none.
def listJson : List Cbor → Option (List Json)
  -- None: the empty list.
  | [] => some []
  -- The first, then the rest.
  | v :: rest => (toJson v).bind fun j => (listJson rest).map (j :: ·)
-- The JSON forms of a map's entries, or nothing when a value has none.
def objectJson : List (Text × Cbor) → Option (List (Text × Json))
  -- None: the empty object.
  | [] => some []
  -- The first value under its key, then the rest.
  | (k, v) :: rest => (toJson v).bind fun j => (objectJson rest).map ((k, j) :: ·)
end

mutual
-- GREEN: the check passes a value exactly when the value has a JSON form.
theorem isJson_iff : ∀ v : Cbor, isJson v = (toJson v).isSome
  -- The plain values pass and have one.
  | .uint _ => by simp [isJson, toJson]
  | .nint _ => by simp [isJson, toJson]
  | .float _ => by simp [isJson, toJson]
  | .bool _ => by simp [isJson, toJson]
  | .text _ => by simp [isJson, toJson]
  | .null => by simp [isJson, toJson]
  -- A byte string and a link do not, and have none.
  | .bytes _ => by simp [isJson, toJson]
  | .cid _ => by simp [isJson, toJson]
  -- An array and a map: by the same law for what they hold.
  | .array items => by simp [isJson, toJson, allJson_iff items]
  | .map es => by simp [isJson, toJson, entriesJson_iff es]
-- The same for every value of a list.
theorem allJson_iff : ∀ vs : List Cbor, allJson vs = (listJson vs).isSome
  -- None: both hold.
  | [] => by simp [allJson, listJson]
  -- The first and the rest: look at whether the first has a JSON form.
  | v :: rest => by
    simp only [allJson, listJson, isJson_iff v, allJson_iff rest]
    cases toJson v <;> simp
-- The same for every value of a map's entries.
theorem entriesJson_iff : ∀ es : List (Text × Cbor), entriesJson es = (objectJson es).isSome
  -- None: both hold.
  | [] => by simp [entriesJson, objectJson]
  -- The first value and the rest, the same way.
  | (_, v) :: rest => by
    simp only [entriesJson, objectJson, isJson_iff v, entriesJson_iff rest]
    cases toJson v <;> simp
end

-- The receiver: `ViewBlockEncoding`'s, which decodes and compares the bytes, and the check.
def takeItem (ser : Cbor → Bytes) (deser : Bytes → Option Cbor) (b : Bytes) : Option ViewItem :=
  -- Keep the accepted item only if its output passes the check.
  (acceptItem ser deser b).filter fun i => isJson (.map i.output)

-- GREEN: the output of an item the receiver takes has a JSON form, so a query can return it.
theorem taken_has_json (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)
    {b : Bytes} {i : ViewItem} (h : takeItem ser deser b = some i) :
    (toJson (.map i.output)).isSome = true := by
  -- It was kept, so it passed the check.
  have hp : isJson (.map i.output) = true := by
    -- Look at what the first two checks accepted.
    unfold takeItem at h
    cases ha : acceptItem ser deser b with
    -- Nothing: then nothing was taken.
    | none => simp [ha] at h
    -- Some item: it was taken only if it passed, and it is `i`.
    | some j =>
      simp only [ha, Option.filter] at h
      split at h
      · rename_i hj; cases h; exact hj
      · cases h
  -- And the check passes only what has a JSON form.
  rw [← isJson_iff]; exact hp

-- GREEN: the receiver takes the bytes of every item a node writes: its output is canonical
-- and was made from JSON, so it has a JSON form. `hser` is `ViewBlockEncoding`'s first
-- hypothesis: the decoder reads back what was written.
theorem takes_what_is_written (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)
    (hser : ∀ v, Canonical v = true → deser (ser v) = some v)
    (i : ViewItem) (ho : Canonical (.map i.output) = true)
    (hj : (toJson (.map i.output)).isSome = true) :
    takeItem ser deser (encodeItem ser i) = some i := by
  -- The bytes are accepted as the item, and the item passes the check.
  simp [takeItem, acceptItem_encodeItem ser deser hser i ho, isJson_iff, hj]

-- An item whose output holds the value `v` under one key.
def holding (group view : CidV1) (v : Cbor) : ViewItem := ⟨group, 0, [(kKey, v)], view⟩

-- RED: without the check the receiver takes an item whose output holds a byte string, which
-- has no JSON form: every query of the view would fail.
theorem red_unchecked_takes_bytes (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)
    (hser : ∀ v, Canonical v = true → deser (ser v) = some v)
    (group view : CidV1) (data : ByteStr) :
    let i := holding group view (.bytes data)
    acceptItem ser deser (encodeItem ser i) = some i ∧ toJson (.map i.output) = none := by
  -- Its bytes are canonical, so they are accepted; and a byte string has no JSON form.
  intro i
  exact ⟨acceptItem_encodeItem ser deser hser i
      (by simp [i, holding, Canonical, canonicalEntries, inOrder]),
    by simp [i, holding, toJson, objectJson]⟩

-- RED: the same for an output holding a link to a block.
theorem red_unchecked_takes_link (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)
    (hser : ∀ v, Canonical v = true → deser (ser v) = some v)
    (group view link : CidV1) :
    let i := holding group view (.cid link)
    acceptItem ser deser (encodeItem ser i) = some i ∧ toJson (.map i.output) = none := by
  -- As above, for a link.
  intro i
  exact ⟨acceptItem_encodeItem ser deser hser i
      (by simp [i, holding, Canonical, canonicalEntries, inOrder]),
    by simp [i, holding, toJson, objectJson]⟩

end ViewOutputJson
