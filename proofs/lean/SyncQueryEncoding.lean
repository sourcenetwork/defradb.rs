/-!
# SyncQueryEncoding: tree entries and query IDs name one thing each

The story, in plain words. Every node that keeps a sync query's tree writes
one entry per matching document. The entry's value lists the document's
heads: a version byte, how many heads, then each head's bytes after its
length. Two nodes compare trees by their roots, so two different head sets
must never write the same value, or the nodes would think the documents
agree when they do not.

A query's ID is a hash of its collection, its filter and the tree's format,
each written after its length, with the filter in a canonical form. If two
different queries wrote the same bytes before the hash, they would share an
ID and two nodes would compare trees of different queries.

What must never happen:
* two different head lists write the same leaf value (`leaf_injective`);
* two different (collection, filter) pairs write the same bytes for the ID
  hash (`idInput_injective`);
* two different filters, in canonical form, write the same bytes
  (`enc_injective`).

How it is modelled. A byte string is a list of naturals. A length is one
token in front of the bytes it counts: the code writes it as an unsigned
LEB128 varint, which is self-delimiting, so reading it back finds where the
counted bytes end exactly as reading one token does. A JSON value is a tree
of the kinds the canonical form keeps apart; an object's entries are the
list the code writes, already sorted by key.

Rust anchors: `leaf_value`, `put_framed` in
`crates/database/db/src/sync_query/leaf.rs`; `QueryId::of`, `canonical` in
`crates/database/db/src/sync_query/id.rs`.
-/

namespace SyncQueryEncoding

-- A string of bytes: each byte is a natural number.
abbrev Bytes := List Nat

-- A field as the code frames it: its length, then its bytes.
def frame (xs : Bytes) : Bytes := xs.length :: xs

-- Several fields framed one after the other.
def frames : List Bytes → Bytes
  -- No field: no bytes.
  | [] => []
  -- The first field's frame, then the rest.
  | x :: xs => frame x ++ frames xs

-- Read one framed field off the front: its bytes and what follows them.
def readFrame : Bytes → Option (Bytes × Bytes)
  -- Nothing to read.
  | [] => none
  -- A length, then that many bytes, if there are enough.
  | n :: rest => if n ≤ rest.length then some (rest.take n, rest.drop n) else none

-- Reading a framed field gives back the field and exactly what followed it.
theorem readFrame_frame (xs r : Bytes) : readFrame (frame xs ++ r) = some (xs, r) := by
  -- The length is the field's, so the take and the drop split at its end.
  simp [frame, readFrame, List.take_left', List.drop_left']

-- Read `k` framed fields off the front.
def readFrames : Nat → Bytes → Option (List Bytes × Bytes)
  -- None left to read.
  | 0, r => some ([], r)
  -- One field, then the other `k`.
  | k + 1, r =>
    match readFrame r with
    -- The first field is not there.
    | none => none
    -- The first field, then the rest of them.
    | some (x, rest) =>
      match readFrames k rest with
      -- The others are not there.
      | none => none
      -- All of them, and what follows.
      | some (xs, out) => some (x :: xs, out)

-- Reading as many fields as were framed gives back every field and exactly
-- what followed them.
theorem readFrames_frames (xs : List Bytes) (r : Bytes) :
    readFrames xs.length (frames xs ++ r) = some (xs, r) := by
  -- One field at a time.
  induction xs with
  -- No field: nothing read, everything follows.
  | nil => simp [readFrames, frames]
  -- The first field reads back, then the others do.
  | cons x xs ih => simp [frames, readFrames, List.append_assoc, readFrame_frame, ih]

-- Two lists of the same number of fields that frame to the same bytes are
-- the same list.
theorem frames_injective (xs ys : List Bytes) (h : frames xs = frames ys)
    (hl : xs.length = ys.length) : xs = ys := by
  -- Both read back from the same bytes, so what they read is the same.
  have hx := readFrames_frames xs []
  have hy := readFrames_frames ys []
  rw [h, hl, hy] at hx
  -- The two readings are one, so the lists are.
  simp at hx
  exact hx.symm

-- A leaf value: the version byte, the number of heads, each head framed.
def leaf (heads : List Bytes) : Bytes := 1 :: heads.length :: frames heads

-- Promise: two head lists with the same leaf value are the same list.
theorem leaf_injective (a b : List Bytes) (h : leaf a = leaf b) : a = b := by
  -- The counts agree, then the framed heads do.
  simp [leaf] at h
  exact frames_injective a b h.2 h.1

-- The bytes the query ID hashes: the domain, the collection, the canonical
-- filter, the leaf version and the two chunk limits, each framed.
def idInput (domain coll filter version target maxChunk : Bytes) : Bytes :=
  frames [domain, coll, filter, version, target, maxChunk]

-- Promise: with the format fixed, two (collection, filter) pairs that give
-- the same bytes are the same pair.
theorem idInput_injective (d v t m c c' f f' : Bytes)
    (h : idInput d c f v t m = idInput d c' f' v t m) : c = c' ∧ f = f' := by
  -- Six fields each side, framed to the same bytes, so field by field equal.
  have := frames_injective _ _ h rfl
  simp at this
  exact this

-- A JSON value as the canonical form keeps the kinds apart. A number is
-- already normalised: a signed integer (zigzagged to a natural), a natural
-- above the signed range, or a float's bits.
inductive Value where
  -- `null`.
  | null
  -- `true` or `false`.
  | bool (b : Bool)
  -- An integer, as its zigzag natural.
  | int (z : Nat)
  -- An integer above the signed range.
  | uint (n : Nat)
  -- A float that is not an integer, as its bits.
  | float (bits : Nat)
  -- A string, as its bytes.
  | str (s : Bytes)
  -- An array of values.
  | arr (items : List Value)
  -- An object: its entries, sorted by key.
  | obj (entries : List (Bytes × Value))

mutual
  -- The canonical bytes of a value: a tag, then its contents.
  def enc : Value → Bytes
    -- Tag 0.
    | .null => [0]
    -- Tags 1 and 2.
    | .bool b => [if b then 2 else 1]
    -- Tag 3, then the zigzag natural.
    | .int z => [3, z]
    -- Tag 4, then the natural.
    | .uint n => [4, n]
    -- Tag 5, then the bits.
    | .float b => [5, b]
    -- Tag 6, then the framed bytes.
    | .str s => 6 :: frame s
    -- Tag 7, the count, then each item.
    | .arr items => 7 :: items.length :: encList items
    -- Tag 8, the count, then each framed key and its value.
    | .obj entries => 8 :: entries.length :: encEntries entries

  -- Each item, one after the other.
  def encList : List Value → Bytes
    -- No item.
    | [] => []
    -- The first item, then the rest.
    | v :: vs => enc v ++ encList vs

  -- Each entry: its framed key, its value, one after the other.
  def encEntries : List (Bytes × Value) → Bytes
    -- No entry.
    | [] => []
    -- The first entry, then the rest.
    | (k, v) :: es => frame k ++ enc v ++ encEntries es
end

mutual
  -- Read one value off the front with `f` steps of fuel: each value and
  -- each list item read takes one.
  def dec : Nat → Bytes → Option (Value × Bytes)
    -- No fuel left.
    | 0, _ => none
    -- No tag to read.
    | _ + 1, [] => none
    -- The tag says which kind follows.
    | f + 1, t :: r =>
      -- Tags 0, 1 and 2 carry nothing more.
      if t = 0 then some (.null, r)
      else if t = 1 then some (.bool false, r)
      else if t = 2 then some (.bool true, r)
      -- Tags 3, 4 and 5 carry one number.
      else if t = 3 then (match r with | z :: r => some (.int z, r) | [] => none)
      else if t = 4 then (match r with | n :: r => some (.uint n, r) | [] => none)
      else if t = 5 then (match r with | b :: r => some (.float b, r) | [] => none)
      -- Tag 6 carries framed bytes.
      else if t = 6 then (readFrame r).map fun (s, r) => (.str s, r)
      -- Tag 7 carries a count, then that many values.
      else if t = 7 then
        (match r with
          | n :: r => (decList f n r).map fun (vs, r) => (.arr vs, r)
          | [] => none)
      -- Tag 8 carries a count, then that many entries.
      else if t = 8 then
        (match r with
          | n :: r => (decEntries f n r).map fun (es, r) => (.obj es, r)
          | [] => none)
      -- Any other tag is not a value.
      else none

  -- Read `n` values off the front.
  def decList : Nat → Nat → Bytes → Option (List Value × Bytes)
    -- None left to read.
    | _, 0, r => some ([], r)
    -- No fuel left.
    | 0, _ + 1, _ => none
    -- One value, then the other `n`.
    | f + 1, n + 1, r =>
      match dec f r with
      | none => none
      | some (v, r) => (decList f n r).map fun (vs, r) => (v :: vs, r)

  -- Read `n` entries off the front: each a framed key, then its value.
  def decEntries : Nat → Nat → Bytes → Option (List (Bytes × Value) × Bytes)
    -- None left to read.
    | _, 0, r => some ([], r)
    -- No fuel left.
    | 0, _ + 1, _ => none
    -- One entry, then the other `n`.
    | f + 1, n + 1, r =>
      match readFrame r with
      | none => none
      | some (k, r) =>
        match dec f r with
        | none => none
        | some (v, r) => (decEntries f n r).map fun (es, r) => ((k, v) :: es, r)
end

mutual
  -- The fuel `dec` needs to read a value back.
  def need : Value → Nat
    -- A container: one for itself, then what its items need.
    | .arr items => needList items + 1
    | .obj entries => needEntries entries + 1
    -- Anything else: one.
    | _ => 1

  -- The fuel `decList` needs: one per item, beyond what the item needs.
  def needList : List Value → Nat
    | [] => 0
    | v :: vs => max (need v) (needList vs) + 1

  -- The fuel `decEntries` needs: one per entry, beyond what its value needs.
  def needEntries : List (Bytes × Value) → Nat
    | [] => 0
    | (_, v) :: es => max (need v) (needEntries es) + 1
end

-- A value never needs zero fuel.
theorem need_pos (v : Value) : 0 < need v := by
  cases v <;> simp [need]

mutual
  -- Reading a value's bytes, with enough fuel, gives back the value and
  -- exactly what followed it.
  theorem dec_enc : ∀ (v : Value) (f : Nat) (r : Bytes), need v ≤ f →
      dec f (enc v ++ r) = some (v, r)
    | v, 0, _, h => absurd h (by have := need_pos v; omega)
    | .null, f + 1, r, _ => by simp [enc, dec]
    | .bool b, f + 1, r, _ => by cases b <;> simp [enc, dec]
    | .int z, f + 1, r, _ => by simp [enc, dec]
    | .uint n, f + 1, r, _ => by simp [enc, dec]
    | .float b, f + 1, r, _ => by simp [enc, dec]
    | .str s, f + 1, r, _ => by simp [enc, dec, readFrame_frame]
    | .arr items, f + 1, r, h => by
      have h' : needList items ≤ f := by simp [need] at h; omega
      simp [enc, dec, List.append_assoc, decList_encList items f r h']
    | .obj entries, f + 1, r, h => by
      have h' : needEntries entries ≤ f := by simp [need] at h; omega
      simp [enc, dec, List.append_assoc, decEntries_encEntries entries f r h']

  -- Reading a list of values back, with enough fuel, gives every value.
  theorem decList_encList : ∀ (vs : List Value) (f : Nat) (r : Bytes), needList vs ≤ f →
      decList f vs.length (encList vs ++ r) = some (vs, r)
    | [], f, r, _ => by simp [encList, decList]
    | _ :: _, 0, _, h => by simp [needList] at h
    | v :: vs, f + 1, r, h => by
      have hv : need v ≤ f := by simp [needList] at h; omega
      have hs : needList vs ≤ f := by simp [needList] at h; omega
      simp [encList, decList, List.append_assoc, dec_enc v f _ hv, decList_encList vs f r hs]

  -- Reading a list of entries back, with enough fuel, gives every entry.
  theorem decEntries_encEntries : ∀ (es : List (Bytes × Value)) (f : Nat) (r : Bytes),
      needEntries es ≤ f → decEntries f es.length (encEntries es ++ r) = some (es, r)
    | [], f, r, _ => by simp [encEntries, decEntries]
    | _ :: _, 0, _, h => by simp [needEntries] at h
    | (k, v) :: es, f + 1, r, h => by
      have hv : need v ≤ f := by simp [needEntries] at h; omega
      have hs : needEntries es ≤ f := by simp [needEntries] at h; omega
      simp [encEntries, decEntries, List.append_assoc, readFrame_frame, dec_enc v f _ hv,
        decEntries_encEntries es f r hs]
end

-- Promise: two values with the same canonical bytes are the same value.
theorem enc_injective (a b : Value) (h : enc a = enc b) : a = b := by
  -- Read both back with fuel enough for either: the readings agree.
  have ha := dec_enc a (max (need a) (need b)) [] (Nat.le_max_left _ _)
  have hb := dec_enc b (max (need a) (need b)) [] (Nat.le_max_right _ _)
  rw [h, hb] at ha
  simp at ha
  exact ha.symm

end SyncQueryEncoding
