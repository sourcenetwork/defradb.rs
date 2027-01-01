import ViewBytes
import ViewUvarint
import ViewCid

/-
# ViewStateKeys: the nine local key families of a view, read back and kept apart

The story, in plain words. A node keeps nine kinds of local key for its views, each a family
of its own in the store's family table:

| Family | Key |
| `h/vh/` | group head key: `h/vh/[ViewColl]/[Gen]/[grouping ID]` |
| `h/vg/` | view's generation: `h/vg/[ViewColl]` |
| `h/vs/` | split count: `h/vs/[ViewColl]/[Gen]` |
| `h/vn/` | entry count: `h/vn/[ViewColl]/[Gen]` |
| `d/vr/` | reverse index: `d/vr/[SourceColl]/[Doc]/[ViewColl]/[Gen]/[grouping ID]` |
| `d/vm/` | member list: `d/vm/[ViewColl]/[Gen]/[grouping ID]/[Doc]` |
| `d/vi/` | position key: `d/vi/[ViewColl]/[Gen]/[grouping ID]/[output index]` |
| `d/vl/` | leaf set: `d/vl/[ViewColl]/[Gen]/[grouping ID]/[leaf hash]` |
| `d/vt/` | staging marker `d/vt/[ViewColl]/[header CID]`, and its item keys `.../[header CID]/[output index]` |

Short IDs and the output index are the store's ordered uvarints (`ViewUvarint`), the
grouping ID and a leaf hash are 32 raw bytes each, and a header CID is its binary CIDv1 (`ViewCid`). Any of those
can hold the separator byte `/`: a short ID 47 is written as `/`, and a hash can hold `/`
anywhere.

What can go wrong, and what is proved here instead:
- a key split at its separators reads the wrong pieces when a piece holds `/`; every key here
  is split by each piece's own length, and reads back to exactly what was written, whatever
  bytes the pieces hold (`readVh_vhKey` and its siblings; `red_text_split_misreads_gid`
  shows the separator split failing);
- a staging marker counted as an item, or an item as a marker: the header CID says where it
  ends, so a marker key ends right after it and an item key goes on with `/` and an index;
  the `Staged` count reads only marker keys (`isMarker_marker`, `isMarker_item`), and the
  range under one header CID holds that version's keys and no other's (`vt_range_exact`);
- a view key falling into the document-value family `d/`, where a collection scan, a
  truncate or a generation's range delete would meet it: with the new rows placed before
  `d/`, every key of the nine families is its own family (`family_vh` ... `family_vt`);
  without them, the five `d/v?/` families fall into `d/` (`red_without_rows_in_d`); and a
  collection's document-value prefix `d/[Coll]/` never starts a view key, nor the other way
  round (`collection_prefix_never_meets_view_keys`);
- a prefix filter built from the wrong bytes: the prefix extractor's entity (families.rs
  `entity_len`: each part followed by a separator) is a prefix of the key it is taken from,
  and the grouping ID is never part of it (`entity_vh` ... `entity_vr`).

The entities, as #3647 now gives them: (view collection, generation) for the group head key,
the member list, the position key and the leaf set; (source collection, document) for the reverse index;
(view collection) alone for the split count and the entry count (`entity_vs`, `entity_vn`);
and (view collection, header CID) for the staging marker and its item keys, through a new
self-delimited CID part in families.rs that ends at the CID's own length with no separator
after it (`entity_vt_marker`, `entity_vt_item`). The pre-fix design gave the split count and
the entry count a (view collection, generation) entity and the staging marker a CID part
followed by a separator; under families.rs's rule those keys had no entity at all. That
pre-fix design is kept as RED witnesses (`red_entity_vs_pre_fix_none`,
`red_entity_vn_pre_fix_none`, `red_entity_vt_marker_pre_fix_none`).

Rust this stands for:
- `crates/engine/storage/src/backends/regolith/families.rs` `FAMILIES`, `family_of`,
  `entity_len`, `Part`: `currentStarts`, `plannedStarts`, `familyOf`, `entityLen`, `Part` here;
  the `h/vh/`, `h/vn/`, `d/vi/` and `d/vt/` rows are in `FAMILIES`, with the
  self-delimited CID part (`Part.cidSelf` here, `Part::CidSelf` there); the other rows are
  planned;
- `crates/engine/storage/src/keys/utils/mod.rs` `encode_uvarint_ascending`, `read_uvarint`;
- `crates/engine/storage/src/keys/datastore/data_store_key.rs` `DataStoreKey`,
  `collection_prefix`: the document-value keys `d/[Coll]/...`;
- `crates/engine/storage/src/keys/view/`: `ViewGroupHeadKey` is `vhKey`, its `parse` is
  `readVh`; `ViewEntryCountKey` is `vnKey`, its `parse` is `readCountKey vnStart`;
  `ViewPositionKey` is `viKey`, its `parse` is `readVi`. Each key's bytes come behind its
  store's namespace byte (`h`, `d`). The view collection and output index are `u32` there,
  and a `parse` refuses a larger number; `keys/view/read.rs` holds the piece readers
  (`readUvarSep`, `readUvarEnd`, `readGidSep`, `readGidEnd`);
- `crates/engine/storage/src/keys/view/generation.rs` `ViewGenerationKey` and its decoder;
  the `h/vg/` row of `FAMILIES`;
- `crates/engine/storage/src/keys/view/staging.rs` `ViewStagingKey`: `marker` is
  `vtMarkerKey`, `item` is `vtItemKey`, its `parse` is `readVt` (the header CID by its own
  length, `cidSelf`);
- planned: `ViewSplitCountKey`, `ViewReverseKey`, `ViewMemberKey`,
  `ViewLeafSetKey` and their decoders, under `keys/view/`.
-/
namespace ViewStateKeys

open ViewBytes ViewUvarint ViewCid

-- A grouping ID: a SHA-256 hash's 32 raw bytes (`crates/foundation/crypto/src/hash.rs`
-- `sha256`), with none of a CID's numbers before them.
abbrev Gid := Fixed 32

/-! ## The starts, as ASCII bytes -/

-- "h/vh/"
def vhStart : Bytes := [104, 47, 118, 104, 47]
-- "h/vg/"
def vgStart : Bytes := [104, 47, 118, 103, 47]
-- "h/vs/"
def vsStart : Bytes := [104, 47, 118, 115, 47]
-- "h/vn/"
def vnStart : Bytes := [104, 47, 118, 110, 47]
-- "d/vr/"
def vrStart : Bytes := [100, 47, 118, 114, 47]
-- "d/vm/"
def vmStart : Bytes := [100, 47, 118, 109, 47]
-- "d/vi/"
def viStart : Bytes := [100, 47, 118, 105, 47]
-- "d/vl/"
def vlStart : Bytes := [100, 47, 118, 108, 47]
-- "d/vt/"
def vtStart : Bytes := [100, 47, 118, 116, 47]
-- "d/": the document-value family (`DataStoreKey` under the `d` namespace).
def dStart : Bytes := [100, 47]

/-! ## The keys -/

-- `h/vh/[V]/[G]/[grouping ID]`
def vhKey (V G : Nat) (g : Gid) : Bytes := vhStart ++ (uvar V ++ (sep :: (uvar G ++ (sep :: g.val))))
-- `h/vg/[V]`
def vgKey (V : Nat) : Bytes := vgStart ++ uvar V
-- `h/vs/[V]/[G]`
def vsKey (V G : Nat) : Bytes := vsStart ++ (uvar V ++ (sep :: uvar G))
-- `h/vn/[V]/[G]`
def vnKey (V G : Nat) : Bytes := vnStart ++ (uvar V ++ (sep :: uvar G))
-- `d/vr/[S]/[D]/[V]/[G]/[grouping ID]`
def vrKey (S D V G : Nat) (g : Gid) : Bytes :=
  vrStart ++ (uvar S ++ (sep :: (uvar D ++ (sep :: (uvar V ++ (sep :: (uvar G ++ (sep :: g.val))))))))
-- `d/vm/[V]/[G]/[grouping ID]/[D]`
def vmKey (V G : Nat) (g : Gid) (D : Nat) : Bytes :=
  vmStart ++ (uvar V ++ (sep :: (uvar G ++ (sep :: (g.val ++ (sep :: uvar D))))))
-- `d/vi/[V]/[G]/[grouping ID]/[output index]`
def viKey (V G : Nat) (g : Gid) (i : Nat) : Bytes :=
  viStart ++ (uvar V ++ (sep :: (uvar G ++ (sep :: (g.val ++ (sep :: uvar i))))))
-- `d/vl/[V]/[G]/[grouping ID]/[leaf hash]`: the set of field-block CIDs a leaf hashes.
def vlKey (V G : Nat) (g l : Gid) : Bytes :=
  vlStart ++ (uvar V ++ (sep :: (uvar G ++ (sep :: (g.val ++ (sep :: l.val))))))
-- `d/vt/[V]/[header CID]`: the staging marker.
def vtMarkerKey (V : Nat) (c : CidBin) : Bytes := vtStart ++ (uvar V ++ (sep :: c.bytes))
-- `d/vt/[V]/[header CID]/[output index]`: one fetched item of a staged version.
def vtItemKey (V : Nat) (c : CidBin) (i : Nat) : Bytes :=
  vtStart ++ (uvar V ++ (sep :: (c.bytes ++ (sep :: uvar i))))

/-! ## Readers of the pieces -/

-- A number, then a separator.
def readUvarSep (bs : Bytes) : Option (Nat × Bytes) :=
  -- Read the number by its own length, then require a separator.
  match readUvar bs with
  -- A separator follows.
  | some (v, b :: r) => if b = sep then some (v, r) else none
  -- The key ended, or no number.
  | _ => none

-- A number followed by a separator reads back, leaving what follows the separator.
theorem readUvarSep_append (v : Nat) (r : Bytes) : readUvarSep (uvar v ++ (sep :: r)) = some (v, r) := by
  -- Read the number, then the separator.
  simp [readUvarSep, readUvar_append]

-- A number that ends the key.
def readUvarEnd (bs : Bytes) : Option Nat :=
  -- Read the number, and require nothing after it.
  match readUvar bs with
  -- Nothing follows.
  | some (v, []) => some v
  -- Something follows, or no number.
  | _ => none

-- A number that ends the key reads back.
theorem readUvarEnd_self (v : Nat) : readUvarEnd (uvar v) = some v := by
  -- Read it, with nothing after it.
  simp [readUvarEnd, readUvar_self]

-- A document short ID, then a separator.
def readDocSep (bs : Bytes) : Option (Nat × Bytes) :=
  -- Read the nonzero number, then require a separator.
  match readDocShortId bs with
  -- A separator follows.
  | some (v, b :: r) => if b = sep then some (v, r) else none
  -- The key ended, or no short ID.
  | _ => none

-- A nonzero document short ID followed by a separator reads back.
theorem readDocSep_append {v : Nat} (hv : v ≠ 0) (r : Bytes) :
    readDocSep (uvar v ++ (sep :: r)) = some (v, r) := by
  -- Read the short ID, then the separator.
  simp [readDocSep, readDocShortId_append hv]

-- A nonzero document short ID that ends the key.
def readDocEnd (bs : Bytes) : Option Nat :=
  -- Read it, and require nothing after it.
  match readDocShortId bs with
  -- Nothing follows.
  | some (v, []) => some v
  -- Something follows, or no short ID.
  | _ => none

-- A nonzero document short ID that ends the key reads back.
theorem readDocEnd_self {v : Nat} (hv : v ≠ 0) : readDocEnd (uvar v) = some v := by
  -- Read it, with nothing after it.
  have h := readDocShortId_append hv []
  -- Without the empty tail.
  rw [List.append_nil] at h
  -- So it ends the key.
  simp [readDocEnd, h]

-- A grouping ID, then a separator: 32 bytes taken by length, whatever they hold.
def readGidSep (bs : Bytes) : Option (Gid × Bytes) :=
  -- Take 32 bytes, then require a separator.
  match readFixed 32 bs with
  -- A separator follows.
  | some (g, b :: r) => if b = sep then some (g, r) else none
  -- The key ended, or too few bytes.
  | _ => none

-- A grouping ID followed by a separator reads back.
theorem readGidSep_append (g : Gid) (r : Bytes) : readGidSep (g.val ++ (sep :: r)) = some (g, r) := by
  -- Take the 32 bytes, then the separator.
  simp [readGidSep, readFixed_append]

-- A grouping ID that ends the key.
def readGidEnd (bs : Bytes) : Option Gid :=
  -- Take 32 bytes, and require nothing after them.
  match readFixed 32 bs with
  -- Nothing follows.
  | some (g, []) => some g
  -- Something follows, or too few bytes.
  | _ => none

-- A grouping ID that ends the key reads back.
theorem readGidEnd_self (g : Gid) : readGidEnd g.val = some g := by
  -- Take the 32 bytes, with nothing after them.
  simp [readGidEnd, readFixed_self]

/-! ## Each family reads back -/

-- Read a group head key.
def readVh (k : Bytes) : Option (Nat × Nat × Gid) :=
  match dropPrefix vhStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarSep r1 with
      | none => none
      | some (gen, r2) =>
        match readGidEnd r2 with
        | none => none
        | some g => some (v, gen, g)

-- A group head key reads back, whatever its grouping ID holds.
theorem readVh_vhKey (V G : Nat) (g : Gid) : readVh (vhKey V G g) = some (V, G, g) := by
  -- Start, view collection, generation, grouping ID.
  simp only [readVh, vhKey, dropPrefix_append, readUvarSep_append, readGidEnd_self]

-- Read a generation key.
def readVg (k : Bytes) : Option Nat :=
  match dropPrefix vgStart k with
  | none => none
  | some r => readUvarEnd r

-- A generation key reads back.
theorem readVg_vgKey (V : Nat) : readVg (vgKey V) = some V := by
  -- Start, then the view collection.
  simp only [readVg, vgKey, dropPrefix_append, readUvarEnd_self]

-- Read a split count or entry count key, after its start.
def readCountKey (start k : Bytes) : Option (Nat × Nat) :=
  match dropPrefix start k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarEnd r1 with
      | none => none
      | some gen => some (v, gen)

-- A split count key reads back.
theorem readVs_vsKey (V G : Nat) : readCountKey vsStart (vsKey V G) = some (V, G) := by
  -- Start, view collection, generation.
  simp only [readCountKey, vsKey, dropPrefix_append, readUvarSep_append, readUvarEnd_self]

-- An entry count key reads back.
theorem readVn_vnKey (V G : Nat) : readCountKey vnStart (vnKey V G) = some (V, G) := by
  -- Start, view collection, generation.
  simp only [readCountKey, vnKey, dropPrefix_append, readUvarSep_append, readUvarEnd_self]

-- Read a reverse index key.
def readVr (k : Bytes) : Option (Nat × Nat × Nat × Nat × Gid) :=
  match dropPrefix vrStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (s, r1) =>
      match readDocSep r1 with
      | none => none
      | some (d, r2) =>
        match readUvarSep r2 with
        | none => none
        | some (v, r3) =>
          match readUvarSep r3 with
          | none => none
          | some (gen, r4) =>
            match readGidEnd r4 with
            | none => none
            | some g => some (s, d, v, gen, g)

-- A reverse index key reads back.
theorem readVr_vrKey (S D V G : Nat) (g : Gid) (hD : D ≠ 0) :
    readVr (vrKey S D V G g) = some (S, D, V, G, g) := by
  -- Start, source collection, document, view collection, generation, grouping ID.
  simp only [readVr, vrKey, dropPrefix_append, readUvarSep_append, readDocSep_append hD,
    readGidEnd_self]

-- Read a member list key.
def readVm (k : Bytes) : Option (Nat × Nat × Gid × Nat) :=
  match dropPrefix vmStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarSep r1 with
      | none => none
      | some (gen, r2) =>
        match readGidSep r2 with
        | none => none
        | some (g, r3) =>
          match readDocEnd r3 with
          | none => none
          | some d => some (v, gen, g, d)

-- A member list key reads back, whatever its grouping ID holds.
theorem readVm_vmKey (V G : Nat) (g : Gid) (D : Nat) (hD : D ≠ 0) :
    readVm (vmKey V G g D) = some (V, G, g, D) := by
  -- Start, view collection, generation, grouping ID, document.
  simp only [readVm, vmKey, dropPrefix_append, readUvarSep_append, readGidSep_append,
    readDocEnd_self hD]

-- Read a leaf-set key.
def readVl (k : Bytes) : Option (Nat × Nat × Gid × Gid) :=
  match dropPrefix vlStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarSep r1 with
      | none => none
      | some (gen, r2) =>
        match readGidSep r2 with
        | none => none
        | some (g, r3) =>
          match readGidEnd r3 with
          | none => none
          | some l => some (v, gen, g, l)

-- A leaf-set key reads back, whatever its grouping ID and leaf hash hold.
theorem readVl_vlKey (V G : Nat) (g l : Gid) :
    readVl (vlKey V G g l) = some (V, G, g, l) := by
  -- Start, view collection, generation, grouping ID, leaf hash.
  simp only [readVl, vlKey, dropPrefix_append, readUvarSep_append, readGidSep_append,
    readGidEnd_self]

-- Read a position key.
def readVi (k : Bytes) : Option (Nat × Nat × Gid × Nat) :=
  match dropPrefix viStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarSep r1 with
      | none => none
      | some (gen, r2) =>
        match readGidSep r2 with
        | none => none
        | some (g, r3) =>
          match readUvarEnd r3 with
          | none => none
          | some i => some (v, gen, g, i)

-- A position key reads back, whatever its grouping ID holds.
theorem readVi_viKey (V G : Nat) (g : Gid) (i : Nat) : readVi (viKey V G g i) = some (V, G, g, i) := by
  -- Start, view collection, generation, grouping ID, output index.
  simp only [readVi, viKey, dropPrefix_append, readUvarSep_append, readGidSep_append,
    readUvarEnd_self]

/-! ## The grouping ID may hold the separator -/

-- A grouping ID made of nothing but separator bytes.
def allSep : Gid := ⟨sep :: List.replicate 31 sep, by simp⟩

-- Even then the group head key reads back: the grouping ID is taken by its length.
theorem readVh_allSep (V G : Nat) : readVh (vhKey V G allSep) = some (V, G, allSep) :=
  -- It is one case of the round trip.
  readVh_vhKey V G allSep

-- A reader in the style of families.rs's `Part::Text`: text up to the next separator, at least one byte.
def readText : Bytes → Option (Bytes × Bytes)
  -- No separator: no text.
  | [] => none
  -- A separator first: empty text, refused.
  | b :: r =>
    if b = sep then none
    else
      match readText r with
      -- Text continues, or ends at the separator after this byte.
      | some (t, rest) => some (b :: t, rest)
      -- The separator right after this byte.
      | none =>
        match r with
        | c :: rest => if c = sep then some ([b], rest) else none
        | [] => none

-- RED (split by separator): reading the grouping ID as text up to the next separator, the
-- way a separator-delimited part is read, fails on a grouping ID that starts with `/`.
def readVhBySeparator (k : Bytes) : Option (Nat × Nat × Bytes) :=
  match dropPrefix vhStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readUvarSep r1 with
      | none => none
      | some (gen, r2) =>
        match readText r2 with
        | none => none
        | some (g, _) => some (v, gen, g)

-- The separator-split reader cannot read a group head key whose grouping ID starts with `/`.
theorem red_text_split_misreads_gid (V G : Nat) : readVhBySeparator (vhKey V G allSep) = none := by
  -- Start, view collection, generation; then the text reader meets `/` first.
  simp [readVhBySeparator, vhKey, dropPrefix_append, readUvarSep_append, allSep, readText]

/-! ## The staging marker and its item keys -/

-- What a `d/vt/` key is: a version's marker, or one of its fetched items.
inductive VtKey where
  -- `d/vt/[V]/[header CID]`
  | marker (V : Nat) (c : CidBin)
  -- `d/vt/[V]/[header CID]/[output index]`
  | item (V : Nat) (c : CidBin) (i : Nat)

-- Read a `d/vt/` key: the header CID by its own length, then either the end or `/` and an index.
def readVt (k : Bytes) : Option VtKey :=
  match dropPrefix vtStart k with
  | none => none
  | some r0 =>
    match readUvarSep r0 with
    | none => none
    | some (v, r1) =>
      match readCid r1 with
      | none => none
      -- The key ends at the CID: a marker.
      | some (c, []) => some (.marker v c)
      -- A separator and an index follow: an item.
      | some (c, b :: r2) =>
        if b = sep then
          match readUvarEnd r2 with
          | some i => some (.item v c i)
          | none => none
        else none

-- A marker key reads back as a marker.
theorem readVt_marker (V : Nat) (c : CidBin) : readVt (vtMarkerKey V c) = some (.marker V c) := by
  -- Start, view collection, then a CID that ends the key.
  simp [readVt, vtMarkerKey, dropPrefix_append, readUvarSep_append, readCid_self]

-- An item key reads back as an item.
theorem readVt_item (V : Nat) (c : CidBin) (i : Nat) :
    readVt (vtItemKey V c i) = some (.item V c i) := by
  -- Start, view collection, CID, separator, index.
  simp [readVt, vtItemKey, dropPrefix_append, readUvarSep_append, readCid_append, readUvarEnd_self]

-- Whether a key counts toward `Staged`: only marker keys do.
def isMarker (k : Bytes) : Bool :=
  match readVt k with
  | some (.marker _ _) => true
  | _ => false

-- A marker key counts.
theorem isMarker_marker (V : Nat) (c : CidBin) : isMarker (vtMarkerKey V c) = true := by
  -- It reads as a marker.
  simp [isMarker, readVt_marker]

-- An item key never counts.
theorem isMarker_item (V : Nat) (c : CidBin) (i : Nat) : isMarker (vtItemKey V c i) = false := by
  -- It reads as an item.
  simp [isMarker, readVt_item]

-- A marker key is never an item key.
theorem marker_ne_item (V V' : Nat) (c c' : CidBin) (i : Nat) : vtMarkerKey V c ≠ vtItemKey V' c' i := by
  -- Equal keys would count the same.
  intro e
  -- But one counts and the other does not.
  have h := isMarker_marker V c
  -- Rewrite the marker as the item.
  rw [e, isMarker_item] at h
  -- `false = true` is impossible.
  exact Bool.false_ne_true h

-- The key range a version's marker starts holds only that version's keys: if a marker key of
-- (V, c) starts the marker key of (V', c'), they are the same version.
theorem vt_range_exact_marker {V V' : Nat} {c c' : CidBin} {x : Bytes}
    (h : vtMarkerKey V c ++ x = vtMarkerKey V' c') : V = V' ∧ c = c' := by
  -- Put both keys in the same shape.
  simp only [vtMarkerKey, List.append_assoc, List.cons_append] at h
  -- The starts are the same; drop them.
  have h1 := append_left_cancel _ _ _ h
  -- The view collections end where they say: the same number, and the same rest.
  obtain ⟨hV, h2⟩ := uvar_reads.cancel h1
  -- Drop the separator.
  have h3 := (List.cons.inj h2).2
  -- The CIDs end where they say: the same CID.
  obtain ⟨hc, _⟩ := bytes_cancel (h3.trans (List.append_nil _).symm)
  -- Both.
  exact ⟨hV, hc⟩

-- And if it starts an item key of (V', c'), it is the same version too.
theorem vt_range_exact_item {V V' : Nat} {c c' : CidBin} {i : Nat} {x : Bytes}
    (h : vtMarkerKey V c ++ x = vtItemKey V' c' i) : V = V' ∧ c = c' := by
  -- Put both keys in the same shape.
  simp only [vtMarkerKey, vtItemKey, List.append_assoc, List.cons_append] at h
  -- The starts are the same; drop them.
  have h1 := append_left_cancel _ _ _ h
  -- The view collections end where they say.
  obtain ⟨hV, h2⟩ := uvar_reads.cancel h1
  -- Drop the separator.
  have h3 := (List.cons.inj h2).2
  -- The CIDs end where they say.
  obtain ⟨hc, _⟩ := bytes_cancel h3
  -- Both.
  exact ⟨hV, hc⟩

/-! ## The prefix extractor's entities (families.rs `entity_len`) -/

-- One part of an entity.
inductive Part where
  -- Any ordered uvarint: a collection's or generation's short ID.
  | uvarint
  -- A document short ID: an ordered uvarint, never zero.
  | docShortId
  -- A binary CID followed by a separator, as every families.rs part is (the pre-fix design).
  | cid
  -- A binary CID that ends at its own length, with no separator after it (families.rs `Part::CidSelf`).
  | cidSelf

-- Whether a part ends at its own length rather than at a separator.
@[simp] def Part.selfDelimited : Part → Bool
  -- Only the self-delimited CID.
  | .cidSelf => true
  -- Every other part is followed by a separator.
  | _ => false

-- Read one part.
def Part.read : Part → Bytes → Option Bytes
  -- A uvarint.
  | .uvarint, bs => (readUvar bs).map Prod.snd
  -- A nonzero uvarint.
  | .docShortId, bs => (readDocShortId bs).map Prod.snd
  -- A CID by its own length.
  | .cid, bs => (readCid bs).map Prod.snd
  -- A CID by its own length.
  | .cidSelf, bs => (readCid bs).map Prod.snd

-- families.rs `entity_len` after the start: each part, then a separator unless the part ends
-- at its own length. Gives the bytes taken.
def entityGo : List Part → Bytes → Option Nat
  -- No parts left: nothing more.
  | [], _ => some 0
  -- Read the part, then require a separator unless it is self-delimited.
  | p :: ps, bs =>
    match p.read bs with
    | none => none
    | some rest =>
      -- A self-delimited part: the entity goes on right after it.
      if p.selfDelimited then (entityGo ps rest).map (fun n => (bs.length - rest.length) + n) else
      match rest with
      | b :: rest' => if b = sep then (entityGo ps rest').map (fun n => (bs.length - rest.length) + 1 + n) else none
      | [] => none

-- families.rs `entity_len`: none for a family with no entity, else the start and every part.
def entityLen (start : Bytes) (parts : List Part) (key : Bytes) : Option Nat :=
  match parts with
  -- No entity.
  | [] => none
  -- Take the start off, then the parts.
  | _ :: _ =>
    match dropPrefix start key with
    | none => none
    | some rest => (entityGo parts rest).map (start.length + ·)

-- No parts left: nothing more is taken.
theorem entityGo_nil (bs : Bytes) : entityGo [] bs = some 0 := rfl

-- A uvarint part followed by a separator takes its bytes and the separator.
theorem entityGo_uvar (ps : List Part) (v : Nat) (R : Bytes) :
    entityGo (.uvarint :: ps) (uvar v ++ (sep :: R)) = (entityGo ps R).map (fun n => (uvar v).length + 1 + n) := by
  -- Read the number; the separator follows.
  simp [entityGo, Part.read, readUvar_append]

-- A document part followed by a separator takes its bytes and the separator.
theorem entityGo_doc (ps : List Part) {v : Nat} (hv : v ≠ 0) (R : Bytes) :
    entityGo (.docShortId :: ps) (uvar v ++ (sep :: R)) = (entityGo ps R).map (fun n => (uvar v).length + 1 + n) := by
  -- Read the short ID; the separator follows.
  simp [entityGo, Part.read, readDocShortId_append hv]

-- A uvarint part that ends the key has no separator after it: no entity.
theorem entityGo_uvar_end (ps : List Part) (v : Nat) : entityGo (.uvarint :: ps) (uvar v) = none := by
  -- Read the number; nothing follows.
  simp [entityGo, Part.read, readUvar_self]

-- A CID part that ends the key has no separator after it: no entity.
theorem entityGo_cid_end (ps : List Part) (c : CidBin) : entityGo (.cid :: ps) c.bytes = none := by
  -- Read the CID; nothing follows.
  simp [entityGo, Part.read, readCid_self]

-- The group head key's entity: start, view collection, generation.
def vhEntity (V G : Nat) : Bytes := vhStart ++ (uvar V ++ (sep :: (uvar G ++ [sep])))

-- The entity is where the extractor puts it, and the grouping ID is not part of it.
theorem entity_vh (V G : Nat) (g : Gid) :
    entityLen vhStart [.uvarint, .uvarint] (vhKey V G g) = some (vhEntity V G).length ∧
      vhEntity V G ++ g.val = vhKey V G g := by
  -- Two parts.
  constructor
  -- Its length: the start, two numbers, two separators.
  · simp [entityLen, vhKey, dropPrefix_append, entityGo_uvar, entityGo_nil, vhEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [vhEntity, vhKey]

-- The member list's and the position key's entity: start, view collection, generation.
def genEntity (start : Bytes) (V G : Nat) : Bytes := start ++ (uvar V ++ (sep :: (uvar G ++ [sep])))

-- The member list key's entity, a prefix of the key, without the grouping ID or the document.
theorem entity_vm (V G : Nat) (g : Gid) (D : Nat) :
    entityLen vmStart [.uvarint, .uvarint] (vmKey V G g D) = some (genEntity vmStart V G).length ∧
      genEntity vmStart V G ++ (g.val ++ (sep :: uvar D)) = vmKey V G g D := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, vmKey, dropPrefix_append, entityGo_uvar, entityGo_nil, genEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [genEntity, vmKey]

-- The leaf-set key's entity, a prefix of the key, without the grouping ID or the leaf hash.
theorem entity_vl (V G : Nat) (g l : Gid) :
    entityLen vlStart [.uvarint, .uvarint] (vlKey V G g l) = some (genEntity vlStart V G).length ∧
      genEntity vlStart V G ++ (g.val ++ (sep :: l.val)) = vlKey V G g l := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, vlKey, dropPrefix_append, entityGo_uvar, entityGo_nil, genEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [genEntity, vlKey]

-- The position key's entity, a prefix of the key, without the grouping ID or the index.
theorem entity_vi (V G : Nat) (g : Gid) (i : Nat) :
    entityLen viStart [.uvarint, .uvarint] (viKey V G g i) = some (genEntity viStart V G).length ∧
      genEntity viStart V G ++ (g.val ++ (sep :: uvar i)) = viKey V G g i := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, viKey, dropPrefix_append, entityGo_uvar, entityGo_nil, genEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [genEntity, viKey]

-- The reverse index's entity: start, source collection, document.
def vrEntity (S D : Nat) : Bytes := vrStart ++ (uvar S ++ (sep :: (uvar D ++ [sep])))

-- The reverse index key's entity, a prefix of the key: one seek finds a document's groups.
theorem entity_vr (S D V G : Nat) (g : Gid) (hD : D ≠ 0) :
    entityLen vrStart [.uvarint, .docShortId] (vrKey S D V G g) = some (vrEntity S D).length ∧
      vrEntity S D ++ (uvar V ++ (sep :: (uvar G ++ (sep :: g.val)))) = vrKey S D V G g := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, vrKey, dropPrefix_append, entityGo_uvar, entityGo_doc _ hD, entityGo_nil, vrEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [vrEntity, vrKey]

-- The split count's entity: start and view collection (#3647). A prefix of the key.
theorem entity_vs (V G : Nat) :
    entityLen vsStart [.uvarint] (vsKey V G) = some (vsStart ++ (uvar V ++ [sep])).length ∧
      (vsStart ++ (uvar V ++ [sep])) ++ uvar G = vsKey V G := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, vsKey, dropPrefix_append, entityGo_uvar, entityGo_nil]
  -- It is a prefix of the key.
  · simp [vsKey]

-- The entry count's entity: start and view collection (#3647). A prefix of the key.
theorem entity_vn (V G : Nat) :
    entityLen vnStart [.uvarint] (vnKey V G) = some (vnStart ++ (uvar V ++ [sep])).length ∧
      (vnStart ++ (uvar V ++ [sep])) ++ uvar G = vnKey V G := by
  -- Two parts.
  constructor
  -- Its length.
  · simp [entityLen, vnKey, dropPrefix_append, entityGo_uvar, entityGo_nil]
  -- It is a prefix of the key.
  · simp [vnKey]

-- A self-delimited CID part takes exactly the CID's bytes, whatever follows.
theorem entityGo_cidSelf (ps : List Part) (c : CidBin) (R : Bytes) :
    entityGo (.cidSelf :: ps) (c.bytes ++ R) = (entityGo ps R).map (fun n => c.bytes.length + n) := by
  -- Read the CID by its own length; no separator is needed.
  simp [entityGo, Part.read, readCid_append]

-- The staging entity: start, view collection, header CID.
def vtEntity (V : Nat) (c : CidBin) : Bytes := vtStart ++ (uvar V ++ (sep :: c.bytes))

-- The staging marker's entity (view collection, header CID) is the whole marker key (#3647).
theorem entity_vt_marker (V : Nat) (c : CidBin) :
    entityLen vtStart [.uvarint, .cidSelf] (vtMarkerKey V c) = some (vtEntity V c).length ∧
      vtEntity V c = vtMarkerKey V c := by
  -- Two parts.
  constructor
  -- Its length: the CID read by its own length ends the entity at the key's end.
  · have h := entityGo_cidSelf [] c []
    -- Without the empty tail.
    rw [List.append_nil] at h
    -- Start, view collection, separator, CID.
    simp [entityLen, vtMarkerKey, dropPrefix_append, entityGo_uvar, h, entityGo_nil, vtEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is the marker key.
  · rfl

-- Each item key of the version has the same entity, a prefix of it. By `vt_range_exact_marker`
-- and `vt_range_exact_item`, no other version's key starts with it.
theorem entity_vt_item (V : Nat) (c : CidBin) (i : Nat) :
    entityLen vtStart [.uvarint, .cidSelf] (vtItemKey V c i) = some (vtEntity V c).length ∧
      vtEntity V c ++ (sep :: uvar i) = vtItemKey V c i := by
  -- Two parts.
  constructor
  -- Its length: the CID read by its own length, whatever follows.
  · simp [entityLen, vtItemKey, dropPrefix_append, entityGo_uvar, entityGo_cidSelf, entityGo_nil,
      vtEntity]
    -- Arithmetic of the lengths.
    omega
  -- It is a prefix of the key.
  · simp [vtEntity, vtItemKey]

-- RED (pre-fix design): the split count key ends at the generation, so a (view collection,
-- generation) entity, each part followed by a separator, finds no entity at all.
theorem red_entity_vs_pre_fix_none (V G : Nat) :
    entityLen vsStart [.uvarint, .uvarint] (vsKey V G) = none := by
  -- The view collection is followed by a separator; the generation by nothing.
  simp [entityLen, vsKey, dropPrefix_append, entityGo_uvar, entityGo_uvar_end]

-- RED (pre-fix design): the same for the entry count key.
theorem red_entity_vn_pre_fix_none (V G : Nat) :
    entityLen vnStart [.uvarint, .uvarint] (vnKey V G) = none := by
  -- The view collection is followed by a separator; the generation by nothing.
  simp [entityLen, vnKey, dropPrefix_append, entityGo_uvar, entityGo_uvar_end]

-- RED (pre-fix design): with a CID part followed by a separator, as every families.rs part is
-- today, the staging marker key, which ends at the header CID, has no entity.
theorem red_entity_vt_marker_pre_fix_none (V : Nat) (c : CidBin) :
    entityLen vtStart [.uvarint, .cid] (vtMarkerKey V c) = none := by
  -- The view collection is followed by a separator; the CID by nothing.
  simp [entityLen, vtMarkerKey, dropPrefix_append, entityGo_uvar, entityGo_cid_end]

/-! ## The family table: the new rows before `d/` -/

-- families.rs `FAMILIES` without any view row, by start, in match order: the table the
-- RED witness below falls into.
-- `fp`, `f` and `s/view-outcome/` are rows of families.rs too.
def currentStarts : List Bytes :=
  [ [98, 109], [98], [116], [102, 112], [102], [115, 47, 97, 114, 114, 105, 118, 97, 108, 47],
    [115, 47, 118, 105, 101, 119, 45, 111, 117, 116, 99, 111, 109, 101, 47],
    [104, 47, 104, 100, 47], [104, 47, 104, 99, 47], [104, 47, 114, 99, 47],
    [104, 47, 112, 47], [104, 47, 114, 47],
    [100, 47, 100, 47], [100, 47, 100, 101, 108, 47], [100, 47, 118, 47],
    [100, 47, 118, 112, 108, 111, 103, 47], [47, 118, 112, 108, 111, 103, 47],
    [100, 47, 105, 112, 108, 111, 103, 47], [47, 105, 112, 108, 111, 103, 47],
    [100, 47, 105, 110, 100, 101, 120, 47], [47, 105, 110, 100, 101, 120, 47],
    [100, 47],
    [97, 47, 122, 97, 110, 122, 105, 98, 97, 114, 47], [97, 47, 97, 99, 112, 47] ]

-- The planned table: the four `h/v?/` rows after `h/r/`, the five `d/v?/` rows before `d/`.
-- families.rs has the `h/vh/`, `h/vn/`, `d/vi/` and `d/vt/` rows of it; the rest are planned.
def plannedStarts : List Bytes :=
  [ [98, 109], [98], [116], [102, 112], [102], [115, 47, 97, 114, 114, 105, 118, 97, 108, 47],
    [115, 47, 118, 105, 101, 119, 45, 111, 117, 116, 99, 111, 109, 101, 47],
    [104, 47, 104, 100, 47], [104, 47, 104, 99, 47], [104, 47, 114, 99, 47],
    [104, 47, 112, 47], [104, 47, 114, 47],
    vhStart, vgStart, vsStart, vnStart,
    [100, 47, 100, 47], [100, 47, 100, 101, 108, 47], [100, 47, 118, 47],
    [100, 47, 118, 112, 108, 111, 103, 47], [47, 118, 112, 108, 111, 103, 47],
    [100, 47, 105, 112, 108, 111, 103, 47], [47, 105, 112, 108, 111, 103, 47],
    [100, 47, 105, 110, 100, 101, 120, 47], [47, 105, 110, 100, 101, 120, 47],
    vrStart, vmStart, viStart, vlStart, vtStart,
    dStart,
    [97, 47, 122, 97, 110, 122, 105, 98, 97, 114, 47], [97, 47, 97, 99, 112, 47] ]

-- families.rs `family_of`: the first family whose start the key starts with.
def familyOf : List Bytes → Bytes → Option Bytes
  -- No family.
  | [], _ => none
  -- This family, or a later one.
  | s :: ss, key => if startsWith key s then some s else familyOf ss key

-- The family every key starting with `t` has, when `t` alone decides it: walk the table until
-- a start `t` begins with; every start before it must diverge from `t`.
def resolves : List Bytes → Bytes → Option Bytes
  -- No family.
  | [], _ => none
  -- This start begins `t`: it wins. It diverges from `t`: skip it. Otherwise undecided.
  | s :: ss, t => if startsWith t s then some s else if diverges s t then resolves ss t else none

-- When `t` decides the family, every key that starts with `t` has it.
theorem familyOf_of_resolves : ∀ (table : List Bytes) (t r : Bytes) (f : Bytes),
    resolves table t = some f → familyOf table (t ++ r) = some f
  -- An empty table decides nothing.
  | [], _, _, _, h => by simp [resolves] at h
  -- Look at the first start.
  | s :: ss, t, r, f, h => by
    -- It begins `t`, or not.
    by_cases hs : startsWith t s = true
    -- It begins `t`, so it begins every longer key: it is the family.
    · simp only [resolves, hs, if_true, Option.some.injEq] at h
      -- Name the family.
      subst h
      -- The longer key starts with it too.
      simp [familyOf, startsWith_extend r hs]
    -- It does not begin `t`; it must diverge from it.
    · simp only [resolves, hs] at h
      -- Look at the divergence check.
      by_cases hd : diverges s t = true
      -- It diverges: no key starting with `t` starts with it.
      · simp only [hd, if_true] at h
        -- So the table goes on to the next start.
        have hn := not_startsWith_of_diverges s t r hd
        -- And the rest of the table decides.
        simp [familyOf, hn, familyOf_of_resolves ss t r f h]
      -- It does not diverge: undecided, contradicting the assumption.
      · simp [hd] at h

-- Each new family owns its keys in the planned table.
-- Group head keys.
theorem family_vh (r : Bytes) : familyOf plannedStarts (vhStart ++ r) = some vhStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Generation keys.
theorem family_vg (r : Bytes) : familyOf plannedStarts (vgStart ++ r) = some vgStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Split counts.
theorem family_vs (r : Bytes) : familyOf plannedStarts (vsStart ++ r) = some vsStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Entry counts.
theorem family_vn (r : Bytes) : familyOf plannedStarts (vnStart ++ r) = some vnStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Reverse index entries.
theorem family_vr (r : Bytes) : familyOf plannedStarts (vrStart ++ r) = some vrStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Member lists.
theorem family_vm (r : Bytes) : familyOf plannedStarts (vmStart ++ r) = some vmStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Position keys.
theorem family_vi (r : Bytes) : familyOf plannedStarts (viStart ++ r) = some viStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Leaf sets.
theorem family_vl (r : Bytes) : familyOf plannedStarts (vlStart ++ r) = some vlStart :=
  familyOf_of_resolves _ _ _ _ (by decide)
-- Staging markers and their items.
theorem family_vt (r : Bytes) : familyOf plannedStarts (vtStart ++ r) = some vtStart :=
  familyOf_of_resolves _ _ _ _ (by decide)

-- RED (no rows): in the table without view rows, the five `d/v?/` families fall into the document-value
-- family `d/`, where a collection scan, a truncate or a range delete would meet them.
theorem red_without_rows_in_d (r : Bytes) :
    familyOf currentStarts (vrStart ++ r) = some dStart ∧
      familyOf currentStarts (vmStart ++ r) = some dStart ∧
      familyOf currentStarts (viStart ++ r) = some dStart ∧
      familyOf currentStarts (vlStart ++ r) = some dStart ∧
      familyOf currentStarts (vtStart ++ r) = some dStart :=
  -- Each start is decided as `d/` by the table without view rows.
  ⟨familyOf_of_resolves _ _ _ _ (by decide), familyOf_of_resolves _ _ _ _ (by decide),
    familyOf_of_resolves _ _ _ _ (by decide), familyOf_of_resolves _ _ _ _ (by decide),
    familyOf_of_resolves _ _ _ _ (by decide)⟩

-- The nine starts are pairwise apart: none begins another.
theorem starts_apart :
    ([vhStart, vgStart, vsStart, vnStart, vrStart, vmStart, viStart, vlStart, vtStart].map fun s =>
      [vhStart, vgStart, vsStart, vnStart, vrStart, vmStart, viStart, vlStart, vtStart].all fun t =>
        decide (s = t) || diverges s t) = List.replicate 9 true := by decide

-- A collection's document-value prefix `d/[Coll]/` (`DataStoreKey::collection_prefix` under
-- the `d` namespace) diverges from every `d/v?/` start whose fourth byte is not `/`:
-- a short ID below 240 is one byte, then a separator; a larger one starts at 0xF0 or above.
theorem collection_prefix_diverges (C x : Nat) (rest : Bytes) (hx : x ≠ sep) :
    diverges (dStart ++ (uvar C ++ [sep])) (100 :: 47 :: 118 :: x :: rest) = true := by
  -- The shape of the short ID's first byte.
  rcases uvar_shape C with ⟨_, he⟩ | ⟨b, r, he, hb⟩
  -- One byte: `C`, then the separator.
  · rw [he]
    -- Compare `d`, `/`, then `C` with `v`, then `/` with `x`.
    by_cases hC : C = 118
    -- `C` is `v`: the next byte `/` differs from `x`.
    · have hx' : ¬ sep = x := fun e => hx e.symm
      -- Compare byte by byte.
      simp [dStart, diverges, hC, hx']
    -- `C` is not `v`: they differ there.
    · simp [dStart, diverges, hC]
  -- A first byte of 0xF0 or more is not `v`.
  · have hb' : ¬ b = 118 := by omega
    -- Compare byte by byte.
    rw [he]
    -- They differ at the third byte.
    simp [dStart, diverges, hb']

-- A collection scan or truncate of `d/[Coll]/` never meets a view key, and no
-- document-value key falls under a view family's start.
theorem collection_prefix_never_meets_view_keys (C : Nat) (r : Bytes) :
    (∀ t ∈ [vrStart, vmStart, viStart, vlStart, vtStart],
      startsWith (t ++ r) (dStart ++ (uvar C ++ [sep])) = false ∧
      startsWith ((dStart ++ (uvar C ++ [sep])) ++ r) t = false) := by
  -- One start at a time.
  intro t ht
  -- Each is `d/v` and a fourth byte that is not `/`.
  have hd : diverges (dStart ++ (uvar C ++ [sep])) t = true := by
    -- The five starts.
    simp only [List.mem_cons, List.mem_nil_iff, or_false] at ht
    -- Each case.
    rcases ht with rfl | rfl | rfl | rfl | rfl <;>
      exact collection_prefix_diverges C _ _ (by simp [sep])
  -- Both ways round.
  exact ⟨not_startsWith_of_diverges _ _ r hd,
    not_startsWith_of_diverges _ _ r (by rw [diverges_comm]; exact hd)⟩

end ViewStateKeys
