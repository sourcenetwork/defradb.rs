import ViewBytes
import ViewCid

/-
# ViewBlockEncoding: one view block, one byte form, one CID

The story, in plain words. A view writes two new kinds of block, each a DAG-CBOR map named
by a CIDv1 (codec 0x71, SHA-256):

- the view item: `group` (its group header's CID), `index` (its output index), `output`
  (the output document), `view` (its view definition's CID);
- the input group header: `kind`, `key`, `priority`, `count`, `parents` (the CIDs of the
  versions it follows, each once, sorted by their binary bytes), `root` (its member tree root's CID, or
  null), `view`.

Who acts: the node that writes a block, and the node that receives one. What can happen: the
writer learns a merge's parents in whatever order they arrived, perhaps one of them twice; the receiver gets bytes from
anyone, and DAG-CBOR readers accept more byte forms than the canonical one (map fields in
another order, for one).

What must never happen: one logical block under two CIDs. The proofs here:
- the writer's bytes depend only on the set of parents, not on the order they arrived in or
  how often one was named, because it drops repeats and sorts by binary bytes
  (`encodeHeader_parents_set`), so two nodes that merge the same heads write the same header
  and the same CID;
- decoding the writer's bytes gives the block back (`decodeHeader_encodeHeader`), and the
  receiver accepts them (`acceptHeader_encodeHeader`);
- the receiver re-encodes what it decoded and accepts only an exact match, so the only bytes
  it ever accepts are the canonical encoding (`acceptHeader_canonical`); bytes with unsorted
  parents (`acceptHeader_rejects_unsorted`), a parent listed twice
  (`acceptHeader_rejects_repeated`) or fields out of order
  (`acceptHeader_rejects_reordered`) are refused, and any two accepted forms of one logical
  block are the same bytes (`accepted_same_content_same_bytes`).

This check sees only bytes. That a header's kind and key fit its view is a second check,
proved in `ViewHeaderKey.lean`.

DAG-CBOR is abstracted at the level these need. A CBOR value is a tree (`Cbor`); the byte
codec is a pair of parameters `ser` and `deser`, with one hypothesis: `deser` reads back what
`ser` wrote of a canonical value (`Canonical`: every map's keys in DAG-CBOR's order, none
twice). That is the DAG-CBOR library's contract, not proved here, and it is all a real codec
gives: `serde_ipld_dagcbor` sorts a map's keys before writing them, so a map written out of
order comes out as the canonical map's bytes, and no reader could give both maps back.
An integer is a `U64`, as in the Rust writer, so the hypothesis never speaks of a number the
writer cannot write. A byte is modelled as a natural number that nothing here keeps below 256,
so one more thing is assumed, not checked: every byte in a byte string, a map key or a CID is
below 256. It holds in Rust, where a byte is a `u8`.
`deser` may accept other byte forms too, such as a map whose keys a peer wrote out of order
by hand; that is exactly what the re-encode check is for. Map keys are
written in DAG-CBOR's canonical order (shorter first, then bytewise), checked by
`headerKeys_canonical` and `itemKeys_canonical`. SHA-256 is the parameter `sha`; its
collision resistance is a hypothesis of `cid_names_one_header`, never an axiom.

Rust this stands for:
- `crates/foundation/defra-core/src/block_encode.rs` `encode`: today's DAG-CBOR writer of
  document blocks, which the view blocks follow;
- `crates/foundation/defra-core/src/block.rs` `generate_cid_from_bytes`: the CIDv1 of the bytes;
- planned: `defra_core::view_block` (planned) `ViewItem`,
  `GroupHeader`, their `encode` and `decode`, and the receiver's re-encode check (planned).

RED witnesses: `red_unsorted_encoder_order_dependent` (an encoder that skips the sort writes
two different byte forms for one merge), `red_sort_only_takes_repeats` (a writer and receiver
that only sort take one parent listed once and twice as two blocks), and `red_reordered_fields_decode` (without the
re-encode check, wire bytes holding the header's fields in reverse key order, which our writer
never produces, decode to the same header under other bytes).
-/
namespace ViewBlockEncoding

open ViewBytes ViewCid

/-! ## Parents: each once, sorted by their binary bytes -/

-- One CID comes no later than another when its binary bytes do.
def cidLe (c d : CidBin) : Bool := lexLe c.bytes d.bytes

-- The parent order: any two CIDs compare one way or the other.
theorem cidLe_total (c d : CidBin) : (cidLe c d || cidLe d c) = true := lexLe_total c.bytes d.bytes

-- The parent order chains.
theorem cidLe_trans (a b c : CidBin) : cidLe a b = true → cidLe b c = true → cidLe a c = true :=
  -- It is the byte order's.
  lexLe_trans a.bytes b.bytes c.bytes

-- Two CIDs that each come no later than the other are the same CID: their bytes are equal.
theorem cidLe_antisymm (c d : CidBin) (h1 : cidLe c d = true) (h2 : cidLe d c = true) : c = d :=
  -- Equal bytes, and a CID's bytes name it.
  bytes_inj (lexLe_antisymm c.bytes d.bytes h1 h2)

-- Two CIDs can be compared for equality.
deriving instance DecidableEq for CidBin

-- Keep one of each parent: the first, with every later repeat of it dropped.
def dropRepeats : List CidBin → List CidBin
  -- Nothing to drop.
  | [] => []
  -- Keep this one, and drop it from the rest.
  | c :: cs => c :: (dropRepeats cs).filter (· ≠ c)

-- Dropping repeats loses no parent and adds none.
theorem mem_dropRepeats (c : CidBin) : ∀ ps : List CidBin, c ∈ dropRepeats ps ↔ c ∈ ps
  -- Nothing in, nothing out.
  | [] => by simp [dropRepeats]
  | d :: ds => by
    -- `c` is the first parent, or is among the rest, where the claim holds by induction.
    simp only [dropRepeats, List.mem_cons, List.mem_filter, mem_dropRepeats c ds,
      decide_eq_true_eq]
    by_cases e : c = d <;> simp [e]

-- After dropping repeats, every parent is there once.
theorem dropRepeats_nodup : ∀ ps : List CidBin, (dropRepeats ps).Nodup
  -- Nothing repeats in an empty list.
  | [] => by simp [dropRepeats]
  | d :: ds => by
    -- The first was dropped from the rest, and the rest has no repeats by induction.
    refine List.nodup_cons.mpr ⟨by simp, ?_⟩
    exact List.Pairwise.sublist (List.filter_sublist _) (dropRepeats_nodup ds)

-- A header's parents as it writes them: each once, sorted by binary bytes.
def sortParents (ps : List CidBin) : List CidBin := (dropRepeats ps).mergeSort cidLe

-- Sorted parents are in order.
theorem sortParents_sorted (ps : List CidBin) :
    (sortParents ps).Pairwise (fun a b => cidLe a b = true) :=
  -- The library's merge sort sorts by any total, chaining order.
  List.sorted_mergeSort (le := cidLe) cidLe_trans cidLe_total (dropRepeats ps)

-- Sorted parents hold each parent once.
theorem sortParents_nodup (ps : List CidBin) : (sortParents ps).Nodup :=
  -- The library's merge sort only reorders, and there were no repeats left.
  (List.mergeSort_perm (dropRepeats ps) cidLe).nodup_iff.mpr (dropRepeats_nodup ps)

-- Sorted parents are exactly the parents given.
theorem mem_sortParents (c : CidBin) (ps : List CidBin) : c ∈ sortParents ps ↔ c ∈ ps :=
  -- Sorting only reorders, and dropping repeats loses no parent.
  (List.mergeSort_perm (dropRepeats ps) cidLe).mem_iff.trans (mem_dropRepeats c ps)

-- Two sorted lists without repeats that hold the same elements are the same list.
theorem eq_of_sorted_set :
    ∀ {l1 l2 : List CidBin}, l1.Pairwise (fun a b => cidLe a b = true) →
      l2.Pairwise (fun a b => cidLe a b = true) → l1.Nodup → l2.Nodup →
      (∀ c, c ∈ l1 ↔ c ∈ l2) → l1 = l2 := by
  -- By the first list.
  intro l1
  -- One element at a time.
  induction l1 with
  -- An empty list has the elements only of the empty list.
  | nil =>
    intro l2 _ _ _ _ same
    cases l2 with
    | nil => rfl
    | cons b s => exact absurd ((same b).mpr (by simp)) (by simp)
  -- A first element, then the rest.
  | cons a t ih =>
    -- The other list, sorted, with the same elements.
    intro l2 h1 h2 n1 n2 same
    -- It is not empty, since it holds `a`.
    cases l2 with
    -- Empty is impossible.
    | nil => exact absurd ((same a).mp (by simp)) (by simp)
    -- Its first element is `b`.
    | cons b s =>
      -- The two first elements are equal: each comes no later than the other.
      have hab : a = b := by
        -- Where `a` sits in the other list.
        rcases List.mem_cons.mp ((same a).mp (by simp)) with h | h
        -- It is its first element.
        · exact h
        -- It is further on; then look where `b` sits in the first list.
        · rcases List.mem_cons.mp ((same b).mpr (by simp)) with h' | h'
          -- `b` is the first list's first element.
          · exact h'.symm
          -- Both are further on: `a` comes no later than `b` and `b` no later than `a`.
          · exact cidLe_antisymm a b ((List.pairwise_cons.mp h1).1 b h')
              ((List.pairwise_cons.mp h2).1 a h)
      -- Use one name for the first element.
      subst hab
      -- Neither rest holds it, so the rests hold the same elements.
      have m1 := List.nodup_cons.mp n1
      have m2 := List.nodup_cons.mp n2
      have hts : ∀ c, c ∈ t ↔ c ∈ s := by
        intro c
        constructor
        · intro hc
          -- `c` is not `a`, so in the other list it is further on.
          rcases List.mem_cons.mp ((same c).mp (List.mem_cons.mpr (Or.inr hc))) with e | e
          · exact absurd (e ▸ hc) m1.1
          · exact e
        · intro hc
          -- The same, the other way round.
          rcases List.mem_cons.mp ((same c).mpr (List.mem_cons.mpr (Or.inr hc))) with e | e
          · exact absurd (e ▸ hc) m2.1
          · exact e
      -- And so they are the same list.
      rw [ih (List.pairwise_cons.mp h1).2 (List.pairwise_cons.mp h2).2 m1.2 m2.2 hts]

-- The same set of parents, in any order and however often each was listed, gives one list.
theorem sortParents_set_eq {ps qs : List CidBin} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    sortParents ps = sortParents qs :=
  -- Both are sorted, have no repeats, and hold the same parents.
  eq_of_sorted_set (sortParents_sorted ps) (sortParents_sorted qs)
    (sortParents_nodup ps) (sortParents_nodup qs)
    (fun c => (mem_sortParents c ps).trans ((same c).trans (mem_sortParents c qs).symm))

-- Sorting sorted parents changes nothing.
theorem sortParents_idem (ps : List CidBin) : sortParents (sortParents ps) = sortParents ps :=
  -- They hold the same parents.
  sortParents_set_eq (fun c => mem_sortParents c ps)

/-! ## DAG-CBOR, at the level needed -/

-- A CBOR value: what a DAG-CBOR block is made of.
inductive Cbor where
  -- An unsigned integer, of 64 bits: DAG-CBOR has no larger one.
  | uint (n : U64)
  -- A byte string.
  | bytes (b : Bytes)
  -- A CID, as tag 42.
  | cid (c : CidBin)
  -- Null.
  | null
  -- An array.
  | array (items : List Cbor)
  -- A map from text keys (their UTF-8 bytes) to values, in the order written.
  | map (entries : List (Bytes × Cbor))

-- The map keys, as their ASCII bytes.
-- "key"
def kKey : Bytes := [107, 101, 121]
-- "kind"
def kKind : Bytes := [107, 105, 110, 100]
-- "root"
def kRoot : Bytes := [114, 111, 111, 116]
-- "view"
def kView : Bytes := [118, 105, 101, 119]
-- "count"
def kCount : Bytes := [99, 111, 117, 110, 116]
-- "group"
def kGroup : Bytes := [103, 114, 111, 117, 112]
-- "index"
def kIndex : Bytes := [105, 110, 100, 101, 120]
-- "output"
def kOutput : Bytes := [111, 117, 116, 112, 117, 116]
-- "parents"
def kParents : Bytes := [112, 97, 114, 101, 110, 116, 115]
-- "priority"
def kPriority : Bytes := [112, 114, 105, 111, 114, 105, 116, 121]

-- DAG-CBOR's canonical key order: a shorter key first, then bytewise.
def keyBefore (a b : Bytes) : Bool :=
  -- Shorter first; equal length, then smaller bytes first.
  decide (a.length < b.length) || (decide (a.length = b.length) && lexLe a b && !decide (a = b))

-- Each key comes strictly before the next.
def inOrder : List Bytes → Bool
  -- Fewer than two keys: in order.
  | [] => true
  -- One key: in order.
  | [_] => true
  -- Compare the first two, then go on.
  | a :: b :: rest => keyBefore a b && inOrder (b :: rest)

-- The header's keys, in the order the writer writes them.
def headerKeys : List Bytes := [kKey, kKind, kRoot, kView, kCount, kParents, kPriority]

-- The view item's keys, in the order the writer writes them.
def itemKeys : List Bytes := [kView, kGroup, kIndex, kOutput]

-- The header's keys are in DAG-CBOR's canonical order.
theorem headerKeys_canonical : inOrder headerKeys = true := by decide

-- The view item's keys are in DAG-CBOR's canonical order.
theorem itemKeys_canonical : inOrder itemKeys = true := by decide

-- Look a key up in a map's entries: the first entry with that key.
def field (k : Bytes) : List (Bytes × Cbor) → Option Cbor
  -- Not there.
  | [] => none
  -- This entry, or a later one.
  | (k', v) :: rest => if k' = k then some v else field k rest

mutual
-- A canonical CBOR value: every map in it, at any depth, has its keys in DAG-CBOR's order,
-- none twice. These are the values whose bytes the codec reads back as written.
def Canonical : Cbor → Bool
  -- A number: canonical.
  | .uint _ => true
  -- A byte string: canonical.
  | .bytes _ => true
  -- A CID: canonical.
  | .cid _ => true
  -- Null: canonical.
  | .null => true
  -- An array: each item canonical.
  | .array items => canonicalAll items
  -- A map: keys in order, each value canonical.
  | .map es => inOrder (es.map Prod.fst) && canonicalEntries es
-- Every value in a list is canonical.
def canonicalAll : List Cbor → Bool
  -- None: all canonical.
  | [] => true
  -- The first, then the rest.
  | v :: rest => Canonical v && canonicalAll rest
-- Every value in a map's entries is canonical.
def canonicalEntries : List (Bytes × Cbor) → Bool
  -- None: all canonical.
  | [] => true
  -- The first value, then the rest.
  | (_, v) :: rest => Canonical v && canonicalEntries rest
end

-- An array of CIDs is canonical.
theorem canonicalAll_cids (ps : List CidBin) : canonicalAll (ps.map .cid) = true := by
  -- One CID at a time.
  induction ps with
  -- No CIDs.
  | nil => simp [canonicalAll]
  -- A CID, then the rest.
  | cons c ps ih => simp [canonicalAll, Canonical, ih]

-- A value that must be an unsigned integer.
def asUint : Cbor → Option U64
  -- It is.
  | .uint n => some n
  -- It is not.
  | _ => none

-- A value that must be a byte string.
def asBytes : Cbor → Option Bytes
  -- It is.
  | .bytes b => some b
  -- It is not.
  | _ => none

-- A value that must be a CID.
def asCid : Cbor → Option CidBin
  -- It is.
  | .cid c => some c
  -- It is not.
  | _ => none

-- A value that must be a CID or null.
def asRoot : Cbor → Option (Option CidBin)
  -- Null: an empty member tree.
  | .null => some none
  -- A CID: the member tree's root.
  | .cid c => some (some c)
  -- Anything else.
  | _ => none

-- A list of values that must all be CIDs.
def asCids : List Cbor → Option (List CidBin)
  -- No values.
  | [] => some []
  -- The first must be a CID, and so must the rest.
  | x :: xs =>
    match asCid x, asCids xs with
    -- Both are.
    | some c, some cs => some (c :: cs)
    -- One is not.
    | _, _ => none

-- A list of CIDs written as CBOR reads back.
theorem asCids_map (ps : List CidBin) : asCids (ps.map .cid) = some ps := by
  -- One CID at a time.
  induction ps with
  -- No CIDs.
  | nil => rfl
  -- A first CID, then the rest.
  | cons p ps ih => simp [asCids, asCid, ih]

-- A value that must be an array of CIDs.
def asCidArray : Cbor → Option (List CidBin)
  -- An array: each item a CID.
  | .array xs => asCids xs
  -- Anything else.
  | _ => none

/-! ## The input group header -/

-- An input group header, as a logical block.
structure Header where
  -- The kind tag.
  kind : U64
  -- The key bytes the grouping ID hashes: for `groupBy` and lens `Fn` groups, themselves a
  -- 32-byte hash of the values (`ViewGroupingId.keyBytes`).
  key : Bytes
  -- Its height in the group's history.
  priority : U64
  -- How many view items it has.
  count : U64
  -- The versions it follows, in whatever order they arrived; the block lists each once.
  parents : List CidBin
  -- Its member tree's root, or none for an empty tree.
  root : Option CidBin
  -- Its view definition.
  view : CidBin

-- A root as CBOR: null or a CID.
def rootCbor : Option CidBin → Cbor
  -- No tree: null.
  | none => .null
  -- A tree: its root's CID.
  | some c => .cid c

-- A root written as CBOR reads back.
theorem asRoot_rootCbor (r : Option CidBin) : asRoot (rootCbor r) = some r := by
  -- Null or a CID.
  cases r <;> rfl

-- The header as a DAG-CBOR map, fields in canonical key order.
def Header.toCbor (h : Header) : Cbor :=
  -- Key, kind, root, view, count, parents, priority.
  .map [(kKey, .bytes h.key), (kKind, .uint h.kind), (kRoot, rootCbor h.root), (kView, .cid h.view),
    (kCount, .uint h.count), (kParents, .array (h.parents.map .cid)), (kPriority, .uint h.priority)]

-- The header written lists its keys in canonical order.
theorem header_writes_headerKeys (h : Header) :
    (match h.toCbor with | .map es => es.map Prod.fst | _ => []) = headerKeys := rfl

-- Read a header from a CBOR map, field by field, as a lenient DAG-CBOR reader would:
-- by key, in any order.
def Header.ofCbor : Cbor → Option Header
  -- A map: read each field by its key.
  | .map es =>
    match (field kKey es).bind asBytes, (field kKind es).bind asUint,
        (field kRoot es).bind asRoot, (field kView es).bind asCid,
        (field kCount es).bind asUint, (field kParents es).bind asCidArray,
        (field kPriority es).bind asUint with
    -- Every field present and of the right type.
    | some key, some kind, some root, some view, some count, some parents, some priority =>
      some ⟨kind, key, priority, count, parents, root, view⟩
    -- A field missing or of the wrong type.
    | _, _, _, _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A written header reads back.
theorem Header.ofCbor_toCbor (h : Header) : Header.ofCbor h.toCbor = some h := by
  -- Name the header's fields.
  obtain ⟨kind, key, priority, count, parents, root, view⟩ := h
  -- Look each field up and read it.
  simp [Header.toCbor, Header.ofCbor, field, kKey, kKind, kRoot, kView, kCount, kParents,
    kPriority, asBytes, asUint, asCid, asCidArray, asRoot_rootCbor, asCids_map]

-- Two headers written as the same CBOR are the same header.
theorem Header.toCbor_inj {a b : Header} (e : a.toCbor = b.toCbor) : a = b := by
  -- Read both back.
  have ha := Header.ofCbor_toCbor a
  -- The second reads back to `b`.
  rw [e, Header.ofCbor_toCbor b] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

-- A root written as CBOR is canonical.
theorem rootCbor_canonical (r : Option CidBin) : Canonical (rootCbor r) = true := by
  -- Null or a CID.
  cases r <;> simp [rootCbor, Canonical]

-- The writer's map of any header is canonical: its keys are `headerKeys`, in order, and
-- every value in it is a number, bytes, a CID, null or an array of CIDs.
theorem Header.toCbor_canonical (h : Header) : Canonical h.toCbor = true := by
  -- The keys are in order.
  have hk := headerKeys_canonical
  -- Unfold the map, its keys and its values.
  simp only [headerKeys] at hk
  simp [Header.toCbor, Canonical, canonicalEntries, hk, rootCbor_canonical, canonicalAll_cids]

-- The canonical form of a header: its parents each once, sorted by binary bytes.
def canon (h : Header) : Header := { h with parents := sortParents h.parents }

-- Putting a canonical header in canonical form changes nothing.
theorem canon_canon (h : Header) : canon (canon h) = canon h := by
  -- Only the parents change, and sorting them twice is sorting them once.
  simp [canon, sortParents_idem]

section
-- DAG-CBOR's byte codec, as parameters: `deser` reads back whatever `ser` wrote.
variable (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)

-- The writer: the canonical form, as DAG-CBOR bytes.
def encodeHeader (h : Header) : Bytes := ser (canon h).toCbor

-- The lenient reader: any bytes `deser` takes, read field by field.
def decodeHeader (b : Bytes) : Option Header := (deser b).bind Header.ofCbor

-- The receiver: decode, re-encode, and accept only if the bytes match exactly.
def acceptHeader (b : Bytes) : Option Header :=
  -- Decode first.
  match decodeHeader deser b with
  -- Decoded: keep it only if it re-encodes to the same bytes.
  | some h => if encodeHeader ser h = b then some h else none
  -- Not even decodable.
  | none => none

-- The writer's bytes depend only on which parents there are, not on their order or repeats.
theorem encodeHeader_parents_set (h : Header) {ps qs : List CidBin} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    encodeHeader ser { h with parents := ps } = encodeHeader ser { h with parents := qs } := by
  -- Both write their parents as one and the same list.
  simp only [encodeHeader, canon, sortParents_set_eq same]

-- So the header's CID does not depend on them either: whoever merges the same heads names
-- the merge with the same CID. (`cidOf` builds the CIDv1 of DAG-CBOR bytes.)
theorem cid_parents_set {Digest : Type} (cidOf : Bytes → Digest) (h : Header)
    {ps qs : List CidBin} (same : ∀ c, c ∈ ps ↔ c ∈ qs) :
    cidOf (encodeHeader ser { h with parents := ps }) = cidOf (encodeHeader ser { h with parents := qs }) := by
  -- Same bytes, same CID.
  rw [encodeHeader_parents_set ser h same]

-- What the DAG-CBOR codec gives: reading back what was written, for a canonical value.
-- Nothing is promised for a map written out of order: the real writer sorts its keys.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

include hser in
-- `ser` never writes two canonical values as the same bytes.
theorem ser_inj {a b : Cbor} (ca : Canonical a = true) (cb : Canonical b = true)
    (e : ser a = ser b) : a = b := by
  -- Read both back.
  have ha := hser a ca
  -- The second reads back to `b`.
  rw [e, hser b cb] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

include hser in
-- Decoding the writer's bytes gives the canonical header.
theorem decodeHeader_encodeHeader (h : Header) :
    decodeHeader deser (encodeHeader ser h) = some (canon h) := by
  -- The codec reads back the map, and the map reads back the header.
  simp [decodeHeader, encodeHeader, hser _ (Header.toCbor_canonical _), Header.ofCbor_toCbor]

include hser in
-- The receiver accepts the writer's bytes.
theorem acceptHeader_encodeHeader (h : Header) :
    acceptHeader ser deser (encodeHeader ser h) = some (canon h) := by
  -- The canonical header re-encodes to the same bytes.
  have hsame : encodeHeader ser (canon h) = encodeHeader ser h := by
    -- Its canonical form is itself.
    simp only [encodeHeader, canon_canon]
  -- Decode first.
  unfold acceptHeader
  -- The bytes decode to the canonical header.
  rw [decodeHeader_encodeHeader ser deser hser h]
  -- And the check passes.
  simp [hsame]

include hser in
-- The receiver accepts only the canonical encoding of a canonical header.
theorem acceptHeader_canonical {b : Bytes} {h : Header} (ha : acceptHeader ser deser b = some h) :
    b = encodeHeader ser h ∧ canon h = h := by
  -- Unfold the receiver's steps.
  unfold acceptHeader at ha
  -- See what the bytes decoded to.
  cases hd : decodeHeader deser b with
  -- Not decodable: nothing was accepted.
  | none => simp [hd] at ha
  -- Decoded to some header `g`.
  | some g =>
    -- Look at the re-encode check.
    simp only [hd] at ha
    -- It passed, and the accepted header is `g`.
    by_cases hc : encodeHeader ser g = b
    -- Passed.
    · rw [if_pos hc] at ha
      -- So `g` is `h`.
      have hg : g = h := Option.some.inj ha
      -- Speak of `g` from now on.
      rw [← hg]
      -- The bytes are the re-encoding, and decoding them gives the canonical form.
      refine ⟨hc.symm, ?_⟩
      -- Decoding the re-encoding gives the canonical form of `g`.
      have hdd := decodeHeader_encodeHeader ser deser hser g
      -- But those bytes are `b`, which decoded to `g`.
      rw [hc, hd] at hdd
      -- So `g` is its own canonical form.
      exact (Option.some.inj hdd).symm
    -- Failed: nothing was accepted.
    · rw [if_neg hc] at ha
      -- Contradiction.
      simp at ha

include hser in
-- Bytes whose parents are not in the written form, out of order or repeated, are refused,
-- though they decode.
theorem acceptHeader_rejects_unsorted (h : Header) (hu : canon h ≠ h) :
    acceptHeader ser deser (ser h.toCbor) = none := by
  -- They decode to `h` itself.
  have hd : decodeHeader deser (ser h.toCbor) = some h := by
    -- The codec reads back the map, and the map reads back `h`.
    simp [decodeHeader, hser _ (Header.toCbor_canonical _), Header.ofCbor_toCbor]
  -- The re-encoding is different bytes: it writes the sorted parents.
  have hc : encodeHeader ser h ≠ ser h.toCbor := by
    -- Equal bytes would mean equal headers.
    intro e
    -- Same bytes, same CBOR, same header.
    exact hu (Header.toCbor_inj
      (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e))
  -- So the check fails.
  simp [acceptHeader, hd, hc]

include hser in
-- Bytes that list a parent twice are refused, even in sorted order.
theorem acceptHeader_rejects_repeated (h : Header) (hr : ¬ h.parents.Nodup) :
    acceptHeader ser deser (ser h.toCbor) = none := by
  -- The canonical form lists each parent once, so `h` is not its own canonical form.
  apply acceptHeader_rejects_unsorted ser deser hser h
  intro e
  -- If it were, its parents would have no repeats.
  apply hr
  rw [← e]
  exact sortParents_nodup h.parents

include hser in
-- Any two accepted byte forms of one logical block, its parents in any order, are the same bytes.
theorem accepted_same_content_same_bytes {b1 b2 : Bytes} {h1 h2 : Header}
    (a1 : acceptHeader ser deser b1 = some h1) (a2 : acceptHeader ser deser b2 = some h2)
    (same : canon h1 = canon h2) : b1 = b2 := by
  -- Each accepted form is the canonical encoding of its header.
  rw [(acceptHeader_canonical ser deser hser a1).1, (acceptHeader_canonical ser deser hser a2).1]
  -- Which is the encoding of the canonical form, the same for both.
  simp only [encodeHeader, same]

include hser in
-- With a hash that has no collisions, a header's CID names one canonical header.
theorem cid_names_one_header {Digest : Type} (sha : Bytes → Digest)
    (hsha : ∀ x y, sha x = sha y → x = y) {h1 h2 : Header}
    (e : sha (encodeHeader ser h1) = sha (encodeHeader ser h2)) : canon h1 = canon h2 :=
  -- Same hash, same bytes, same CBOR, same canonical header.
  Header.toCbor_inj
    (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) (hsha _ _ e))

-- A header whose fields are written in reverse key order: not canonical bytes.
def Header.toCborReversed (h : Header) : Cbor :=
  -- The same entries as `toCbor`, last key first.
  .map [(kPriority, .uint h.priority), (kParents, .array (h.parents.map .cid)), (kCount, .uint h.count),
    (kView, .cid h.view), (kRoot, rootCbor h.root), (kKind, .uint h.kind), (kKey, .bytes h.key)]

-- The reversed map is not canonical: its keys run backwards. The codec promises nothing
-- for it, and our writer never writes it (it would sort the keys back).
theorem Header.toCborReversed_not_canonical (h : Header) : Canonical h.toCborReversed = false := by
  -- The first two keys, "priority" then "parents", are out of order.
  simp [Header.toCborReversed, Canonical, inOrder, keyBefore, kPriority, kParents]

include hser in
-- RED (no re-encode check): wire bytes `rev` that a peer wrote by hand, holding the header's
-- fields in reverse key order, which a lenient reader takes as that map (`hrev`), decode to
-- the same header, and are not the writer's bytes. A receiver that only decoded would store
-- one header under a second CID.
-- This is conditional on purpose: `hrev` says the decoder is lenient about key order, a fact
-- about the real DAG-CBOR library that no toy codec here could witness. A strict decoder
-- satisfies `hser` and no `rev` satisfies `hrev`; then nothing reaches the bug, and the
-- re-encode check costs nothing. Whether `serde_ipld_dagcbor` takes such bytes is checked
-- against the real library by the planned receiver's unit test, with a hand-written fixture
-- of the header's keys in reverse order: the writer's bytes accepted, the reversed refused.
theorem red_reordered_fields_decode (h : Header) (hc : canon h = h) (rev : Bytes)
    (hrev : deser rev = some h.toCborReversed) :
    decodeHeader deser rev = some h ∧ rev ≠ encodeHeader ser h := by
  -- Two parts.
  constructor
  -- The lenient reader finds every field by its key, in any order.
  · obtain ⟨kind, key, priority, count, parents, root, view⟩ := h
    -- Look each field up in the reversed map.
    simp [decodeHeader, hrev, Header.toCborReversed, Header.ofCbor, field, kKey,
      kKind, kRoot, kView, kCount, kParents, kPriority, asBytes, asUint, asCid, asCidArray,
      asRoot_rootCbor, asCids_map]
  -- The bytes differ from the writer's: those read back as the canonical map.
  · intro e
    -- The writer's bytes are the canonical map's, `h` being canonical.
    rw [encodeHeader, hc] at e
    -- Reading the writer's bytes gives the canonical map back.
    have hw := hser _ (Header.toCbor_canonical h)
    -- But they are `rev`, which reads as the reversed map.
    rw [← e, hrev] at hw
    -- The two maps differ: the first key is "priority" in one and "key" in the other.
    simp [Header.toCborReversed, Header.toCbor, kKey, kPriority] at hw

include hser in
-- And the receiver refuses those reversed bytes, while it accepts the writer's
-- (`acceptHeader_encodeHeader`). This holds for a strict decoder too: one that refuses the
-- bytes leaves the receiver nothing to decode.
theorem acceptHeader_rejects_reordered (h : Header) (hc : canon h = h) (rev : Bytes)
    (hrev : deser rev = some h.toCborReversed) :
    acceptHeader ser deser rev = none := by
  -- They decode to `h`, but re-encode to other bytes.
  have hr := red_reordered_fields_decode ser deser hser h hc rev hrev
  -- So the check fails.
  simp [acceptHeader, hr.1, Ne.symm hr.2]

-- RED (no sort): an encoder that writes the parents in arrival order.
def encodeHeaderNoSort (h : Header) : Bytes := ser h.toCbor

include hser in
-- It writes two different byte forms for one merge whose two parents arrived in different orders.
theorem red_unsorted_encoder_order_dependent (h : Header) {c d : CidBin} (hcd : c ≠ d) :
    encodeHeaderNoSort ser { h with parents := [c, d] } ≠ encodeHeaderNoSort ser { h with parents := [d, c] } := by
  -- Equal bytes would mean equal headers.
  intro e
  -- Same bytes, same CBOR, same header.
  have hh := Header.toCbor_inj
    (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e)
  -- Equal headers have equal parent lists.
  have hp := congrArg Header.parents hh
  -- Their first parents are equal, so `c` is `d`, which it is not.
  exact hcd (List.cons.inj hp).1

-- RED (sort only): an encoder that sorts the parents and keeps repeats.
def encodeHeaderSortOnly (h : Header) : Bytes :=
  ser { h with parents := h.parents.mergeSort cidLe }.toCbor

include hser in
-- One parent listed once and listed twice are both already sorted, so each is the encoder's own
-- output and a receiver that re-encodes with it takes both, and the bytes differ: one set of
-- parents under two CIDs. The real writer gives both the same bytes.
theorem red_sort_only_takes_repeats (h : Header) (c : CidBin) :
    encodeHeaderSortOnly ser { h with parents := [c] } = ser { h with parents := [c] }.toCbor ∧
    encodeHeaderSortOnly ser { h with parents := [c, c] } = ser { h with parents := [c, c] }.toCbor ∧
    ser { h with parents := [c] }.toCbor ≠ ser { h with parents := [c, c] }.toCbor ∧
    encodeHeader ser { h with parents := [c] } = encodeHeader ser { h with parents := [c, c] } := by
  -- A CID comes no later than itself.
  have hcc : cidLe c c = true := by simpa using cidLe_total c c
  -- So both lists are sorted already, and sorting leaves them alone.
  have s1 : [c].mergeSort cidLe = [c] := List.mergeSort_of_sorted (by simp)
  have s2 : [c, c].mergeSort cidLe = [c, c] := List.mergeSort_of_sorted (by simp [hcc])
  refine ⟨by simp only [encodeHeaderSortOnly, s1], by simp only [encodeHeaderSortOnly, s2], ?_, ?_⟩
  · -- Equal bytes would mean equal headers, with equally many parents.
    intro e
    have hh := Header.toCbor_inj
      (ser_inj ser deser hser (Header.toCbor_canonical _) (Header.toCbor_canonical _) e)
    have hp := congrArg (fun x => x.parents.length) hh
    simp at hp
  · -- The same set of parents.
    exact encodeHeader_parents_set ser h (by simp)

end

/-! ## The view item -/

-- A view item, as a logical block.
structure ViewItem where
  -- Its group header's CID.
  group : CidBin
  -- Its output index.
  index : U64
  -- The output document, a DAG-CBOR map.
  output : Cbor
  -- Its view definition's CID.
  view : CidBin

-- The view item as a DAG-CBOR map, fields in canonical key order.
def ViewItem.toCbor (i : ViewItem) : Cbor :=
  -- View, group, index, output.
  .map [(kView, .cid i.view), (kGroup, .cid i.group), (kIndex, .uint i.index), (kOutput, i.output)]

-- The view item written lists its keys in canonical order.
theorem item_writes_itemKeys (i : ViewItem) :
    (match i.toCbor with | .map es => es.map Prod.fst | _ => []) = itemKeys := rfl

-- The writer's map of a view item is canonical when its output is: the keys are
-- `itemKeys`, in order, and the other values are CIDs and a number.
theorem ViewItem.toCbor_canonical (i : ViewItem) (ho : Canonical i.output = true) :
    Canonical i.toCbor = true := by
  -- The keys are in order.
  have hk := itemKeys_canonical
  -- Unfold the map, its keys and its values.
  simp only [itemKeys] at hk
  simp [ViewItem.toCbor, Canonical, canonicalEntries, hk, ho]

-- Read a view item from a CBOR map, field by field.
def ViewItem.ofCbor : Cbor → Option ViewItem
  -- A map: read each field by its key.
  | .map es =>
    match (field kView es).bind asCid, (field kGroup es).bind asCid,
        (field kIndex es).bind asUint, field kOutput es with
    -- Every field present and of the right type.
    | some view, some group, some index, some output => some ⟨group, index, output, view⟩
    -- A field missing or of the wrong type.
    | _, _, _, _ => none
  -- Not a map.
  | _ => none

-- A written view item reads back.
theorem ViewItem.ofCbor_toCbor (i : ViewItem) : ViewItem.ofCbor i.toCbor = some i := by
  -- Name the item's fields.
  obtain ⟨group, index, output, view⟩ := i
  -- Look each field up and read it.
  simp [ViewItem.toCbor, ViewItem.ofCbor, field, kView, kGroup, kIndex, kOutput, asCid, asUint]

-- Two view items written as the same CBOR are the same item.
theorem ViewItem.toCbor_inj {a b : ViewItem} (e : a.toCbor = b.toCbor) : a = b := by
  -- Read both back.
  have ha := ViewItem.ofCbor_toCbor a
  -- The second reads back to `b`.
  rw [e, ViewItem.ofCbor_toCbor b] at ha
  -- One reading, one answer.
  exact (Option.some.inj ha).symm

section
-- DAG-CBOR's byte codec, as parameters.
variable (ser : Cbor → Bytes) (deser : Bytes → Option Cbor)

-- The writer.
def encodeItem (i : ViewItem) : Bytes := ser i.toCbor

-- The lenient reader.
def decodeItem (b : Bytes) : Option ViewItem := (deser b).bind ViewItem.ofCbor

-- The receiver: decode, re-encode, and accept only an exact match.
def acceptItem (b : Bytes) : Option ViewItem :=
  -- Decode first.
  match decodeItem deser b with
  -- Decoded: keep it only if it re-encodes to the same bytes.
  | some i => if encodeItem ser i = b then some i else none
  -- Not decodable.
  | none => none

-- What the DAG-CBOR codec gives: reading back what was written, for a canonical value.
variable (hser : ∀ v, Canonical v = true → deser (ser v) = some v)

include hser in
-- The receiver accepts the writer's bytes of an item whose output is canonical (the output
-- document as the writer writes it), and they decode to the item.
theorem acceptItem_encodeItem (i : ViewItem) (ho : Canonical i.output = true) :
    acceptItem ser deser (encodeItem ser i) = some i := by
  -- They decode to the item, which re-encodes to the same bytes.
  simp [acceptItem, decodeItem, encodeItem, hser _ (ViewItem.toCbor_canonical i ho),
    ViewItem.ofCbor_toCbor]

-- The receiver accepts only the writer's bytes of what it accepted.
theorem acceptItem_canonical {b : Bytes} {i : ViewItem} (ha : acceptItem ser deser b = some i) :
    b = encodeItem ser i := by
  -- Unfold the receiver's steps.
  unfold acceptItem at ha
  -- See what the bytes decoded to.
  cases hd : decodeItem deser b with
  -- Not decodable: nothing was accepted.
  | none => simp [hd] at ha
  -- Decoded to some item `j`.
  | some j =>
    -- Look at the re-encode check.
    simp only [hd] at ha
    -- Passed or failed.
    by_cases hc : encodeItem ser j = b
    -- Passed: the accepted item is `j`, and the bytes its encoding.
    · rw [if_pos hc] at ha
      -- So `j` is `i`.
      have hj : j = i := Option.some.inj ha
      -- Speak of `j`.
      rw [← hj]
      -- The bytes are its encoding.
      exact hc.symm
    -- Failed: nothing was accepted.
    · rw [if_neg hc] at ha
      -- Contradiction.
      simp at ha

include hser in
-- Different view items are different bytes: a view item's CID covers its group, index,
-- output and view definition.
theorem encodeItem_inj {a b : ViewItem} (ha : Canonical a.output = true)
    (hb : Canonical b.output = true) (e : encodeItem ser a = encodeItem ser b) : a = b :=
  -- Same bytes, same CBOR, same item.
  ViewItem.toCbor_inj (ser_inj ser deser hser (ViewItem.toCbor_canonical a ha)
    (ViewItem.toCbor_canonical b hb) e)

end

end ViewBlockEncoding
